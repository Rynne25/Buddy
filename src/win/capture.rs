//! Screen capture via `Windows.Graphics.Capture` (D3D11 free-threaded frame pool
//! with staging readback) and a GDI `BitBlt` fallback for virtual/headless displays.
//! Always applies password-manager blackout BEFORE resizing or JPEG encoding.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HBITMAP, HDC,
    HGDIOBJ, HMONITOR, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::Interface;

use crate::types::{Bgra, BuddyError, RectPx, Result, ScreenFrame};
use crate::win::com;
use crate::win::frame;
use crate::win::jpeg::WicJpegEncoder;
use crate::win::privacy;
use crate::win::winlist;

const PIXEL_FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
const FIRST_FRAME_WAIT: Duration = Duration::from_secs(2);

fn cap_err(what: &'static str) -> impl Fn(windows::core::Error) -> BuddyError {
    move |e| BuddyError::Capture(format!("{what}: {e}"))
}

struct D3d {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
}

impl D3d {
    fn new() -> Result<Self> {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        // SAFETY: valid out-pointers for D3D11CreateDevice.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(cap_err("D3D11CreateDevice"))?;
        let device = device.ok_or_else(|| BuddyError::Capture("no D3D11 device".into()))?;
        let context = context.ok_or_else(|| BuddyError::Capture("no D3D11 context".into()))?;
        // Free-threaded WGC pools share this device from an OS capture thread.
        let mt: ID3D11Multithread = context.cast().map_err(cap_err("ID3D11Multithread"))?;
        // SAFETY: valid immediate context; enables internal mutex locking.
        let _ = unsafe { mt.SetMultithreadProtected(true) };
        let dxgi: IDXGIDevice = device.cast().map_err(cap_err("IDXGIDevice"))?;
        // SAFETY: valid DXGI device owned by us.
        let winrt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|i| i.cast())
            .map_err(cap_err("CreateDirect3D11DeviceFromDXGIDevice"))?;
        Ok(Self {
            device,
            context,
            winrt,
        })
    }

    fn read_texture(&self, texture: &ID3D11Texture2D, size: SizeInt32) -> Result<Bgra> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: staging texture is created, copied, mapped, and unmapped on this thread.
        unsafe {
            texture.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut staging: Option<ID3D11Texture2D> = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .map_err(cap_err("staging texture"))?;
            let staging = staging.ok_or_else(|| BuddyError::Capture("no staging texture".into()))?;
            self.context.CopyResource(&staging, texture);

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(cap_err("map staging texture"))?;
            let w = (size.Width.max(1) as u32).min(desc.Width);
            let h = (size.Height.max(1) as u32).min(desc.Height);
            let pitch = mapped.RowPitch as usize;
            let row = w as usize * 4;
            // Last row may end right after pixels without trailing pitch padding.
            let res = if mapped.pData.is_null() || h == 0 || row == 0 || pitch < row {
                Err(BuddyError::Capture("short texture readback".into()))
            } else {
                let len = pitch * (h as usize - 1) + row;
                let bytes = std::slice::from_raw_parts(mapped.pData as *const u8, len);
                frame::from_rows(w, h, pitch, bytes)
            };
            self.context.Unmap(&staging, 0);
            res
        }
    }
}

struct Stream {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
    last: Option<Bgra>,
}

impl Stream {
    fn open(d3d: &D3d, item: GraphicsCaptureItem) -> Result<Self> {
        let size = item.Size().map_err(cap_err("item size"))?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d.winrt, PIXEL_FORMAT, 2, size)
            .map_err(cap_err("frame pool"))?;
        let session = pool.CreateCaptureSession(&item).map_err(cap_err("capture session"))?;
        session.StartCapture().map_err(cap_err("start capture"))?;
        Ok(Self {
            pool,
            session,
            size,
            last: None,
        })
    }

    fn latest(&mut self, d3d: &D3d) -> Result<Bgra> {
        let deadline = Instant::now()
            + if self.last.is_none() {
                FIRST_FRAME_WAIT
            } else {
                Duration::ZERO
            };
        loop {
            let mut newest = None;
            while let Ok(f) = self.pool.TryGetNextFrame() {
                if let Some(old) = newest.replace(f) {
                    let _ = old.Close();
                }
            }
            if let Some(f) = newest {
                let content = f.ContentSize().map_err(cap_err("content size"))?;
                if !frame::has_pixels(content.Width, content.Height) {
                    // Empty frames arrive during resize/minimize; Recreate rejects <= 0.
                    let _ = f.Close();
                } else {
                    let surface = f.Surface().map_err(cap_err("frame surface"))?;
                    let access: IDirect3DDxgiInterfaceAccess =
                        surface.cast().map_err(cap_err("surface access"))?;
                    // SAFETY: WGC surface wraps a D3D11 texture created on our device.
                    let tex: ID3D11Texture2D =
                        unsafe { access.GetInterface() }.map_err(cap_err("get texture"))?;
                    let img = d3d.read_texture(&tex, content);
                    let _ = f.Close();
                    if content.Width != self.size.Width || content.Height != self.size.Height {
                        self.pool
                            .Recreate(&d3d.winrt, PIXEL_FORMAT, 2, content)
                            .map_err(cap_err("recreate pool"))?;
                        self.size = content;
                    }
                    self.last = Some(img?);
                }
            }
            if self.last.is_some() || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.last
            .clone()
            .ok_or_else(|| BuddyError::Capture("WGC returned no frame".into()))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

fn wgc_supported() -> bool {
    let mut session_id = 0u32;
    // SAFETY: query own process session ID into valid out-pointer.
    let in_session_0 = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session_id) }
        .is_ok()
        && session_id == 0;
    if in_session_0 {
        return false;
    }
    GraphicsCaptureSession::IsSupported().unwrap_or(false)
}

fn stale_monitor_keys(old: &[(HMONITOR, RectPx)], new: &[(HMONITOR, RectPx)]) -> Vec<isize> {
    old.iter()
        .enumerate()
        .filter_map(|(i, (h, r))| {
            let survives = new.get(i).is_some_and(|(nh, nr)| nh.0 == h.0 && nr == r);
            (!survives).then_some(-((i as isize) + 1))
        })
        .collect()
}

/// Stateful screen capturer keeping WGC sessions open between frames (retaining
/// Windows' capture border indicator) and falling back to GDI when WGC fails.
///
/// Caller thread must initialize COM (`com::ComGuard::init_mta()`).
pub struct ScreenCapture {
    d3d: Option<D3d>,
    jpeg: WicJpegEncoder,
    monitors: Vec<(HMONITOR, RectPx)>,
    streams: HashMap<isize, Stream>,
}

impl ScreenCapture {
    pub fn new() -> Result<Self> {
        let jpeg = WicJpegEncoder::new()?;
        let monitors = com::display_monitors();
        if monitors.is_empty() {
            return Err(BuddyError::Capture("no active display monitors".into()));
        }
        let d3d = if wgc_supported() {
            match D3d::new() {
                Ok(d) => Some(d),
                Err(e) => {
                    tracing::warn!("WGC D3D11 init failed, using GDI fallback: {e}");
                    None
                }
            }
        } else {
            tracing::warn!("WGC unsupported in this session, using GDI fallback");
            None
        };
        Ok(Self {
            d3d,
            jpeg,
            monitors,
            streams: HashMap::new(),
        })
    }

    fn refresh_layout(&mut self) {
        let fresh = com::display_monitors();
        if fresh.is_empty() {
            return;
        }
        for key in stale_monitor_keys(&self.monitors, &fresh) {
            self.streams.remove(&key);
        }
        self.monitors = fresh;
    }

    fn grab_wgc(&mut self, display_index: usize, handle: HMONITOR) -> Result<Bgra> {
        let Some(d3d) = self.d3d.as_ref() else {
            return Err(BuddyError::Capture("WGC device unavailable".into()));
        };
        let key = -((display_index as isize) + 1);
        if let std::collections::hash_map::Entry::Vacant(slot) = self.streams.entry(key) {
            let interop: IGraphicsCaptureItemInterop =
                windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                    .map_err(cap_err("IGraphicsCaptureItemInterop"))?;
            // SAFETY: valid HMONITOR returned by EnumDisplayMonitors.
            let item: GraphicsCaptureItem =
                unsafe { interop.CreateForMonitor(handle) }.map_err(cap_err("CreateForMonitor"))?;
            slot.insert(Stream::open(d3d, item)?);
        }
        let d3d = self.d3d.as_ref().expect("checked above");
        match self.streams.get_mut(&key).expect("inserted").latest(d3d) {
            Ok(img) => Ok(img),
            Err(e) => {
                // Drop broken stream so the next capture can rebuild cleanly if display recovered.
                self.streams.remove(&key);
                Err(e)
            }
        }
    }

    /// Capture one display, black out visible password-manager windows BEFORE resizing
    /// or JPEG encoding, fit to `max_edge`, encode JPEG via WIC, and compute SHA-256.
    pub fn capture_frame(
        &mut self,
        display_index: usize,
        max_edge: u32,
        quality: f32,
    ) -> Result<ScreenFrame> {
        self.refresh_layout();
        let (handle, region) = *self
            .monitors
            .get(display_index)
            .ok_or_else(|| BuddyError::Capture(format!("invalid display_index {display_index}")))?;

        // Snapshot vaults before AND after grab so windows opening/closing mid-capture are covered.
        let before_wins = winlist::try_enumerate_windows()?;
        let mut hide = privacy::compute_visible_blackout_rects(&before_wins, region);

        let mut raw = match self.grab_wgc(display_index, handle) {
            Ok(img) => img,
            Err(e) => {
                tracing::warn!("WGC capture failed on display {display_index}, falling back to GDI: {e}");
                capture_monitor_gdi_fallback(region)?
            }
        };

        let after_wins = winlist::try_enumerate_windows()?;
        hide.extend(privacy::compute_visible_blackout_rects(&after_wins, region));
        privacy::blackout_rects(&mut raw, region, &hide);

        let (dst_w, dst_h) = frame::fit_dimensions(raw.width, raw.height, max_edge);
        let fitted = frame::resize_bgra_box(&raw, dst_w, dst_h);
        let jpeg = self.jpeg.encode(&fitted, quality)?;
        let sha256 = frame::bytes_hash(&jpeg);

        Ok(ScreenFrame {
            jpeg,
            width: fitted.width,
            height: fitted.height,
            region,
            sha256,
            display_index,
            bgra: Some(fitted),
        })
    }
}

struct ScreenDc(HDC);
impl Drop for ScreenDc {
    fn drop(&mut self) {
        // SAFETY: acquired via GetDC(None).
        unsafe {
            let _ = ReleaseDC(None, self.0);
        }
    }
}

struct MemDc(HDC);
impl Drop for MemDc {
    fn drop(&mut self) {
        // SAFETY: acquired via CreateCompatibleDC.
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

struct BitmapGuard(HBITMAP);
impl Drop for BitmapGuard {
    fn drop(&mut self) {
        // SAFETY: acquired via CreateCompatibleBitmap.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.0.0));
        }
    }
}

/// Capture a desktop region using GDI `BitBlt` + `GetDIBits` (fallback when WGC is unavailable).
pub fn capture_monitor_gdi_fallback(region: RectPx) -> Result<Bgra> {
    if region.is_empty() {
        return Err(BuddyError::Capture("GDI fallback: empty region".into()));
    }
    let w = region.w;
    let h = region.h;

    // SAFETY: GDI resources are released deterministically by RAII guards above.
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(BuddyError::Capture("GDI fallback: GetDC failed".into()));
        }
        let screen = ScreenDc(screen_dc);

        let mem_dc = CreateCompatibleDC(Some(screen.0));
        if mem_dc.is_invalid() {
            return Err(BuddyError::Capture("GDI fallback: CreateCompatibleDC failed".into()));
        }
        let mem = MemDc(mem_dc);

        let bmp = CreateCompatibleBitmap(screen.0, w, h);
        if bmp.is_invalid() {
            return Err(BuddyError::Capture(
                "GDI fallback: CreateCompatibleBitmap failed".into(),
            ));
        }
        let bmp_guard = BitmapGuard(bmp);
        let prev = SelectObject(mem.0, HGDIOBJ(bmp_guard.0.0));
        if prev.is_invalid() {
            return Err(BuddyError::Capture("GDI fallback: SelectObject failed".into()));
        }

        let blt_res = BitBlt(
            mem.0,
            0,
            0,
            w,
            h,
            Some(screen.0),
            region.x,
            region.y,
            SRCCOPY | CAPTUREBLT,
        );
        // Restore old bitmap before GetDIBits and before Drop deletes bmp.
        let _ = SelectObject(mem.0, prev);
        blt_res.map_err(cap_err("GDI BitBlt"))?;

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let byte_len = (w as usize)
            .checked_mul(h as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| BuddyError::Capture("GDI fallback: buffer overflow".into()))?;
        let mut data = vec![0u8; byte_len];
        let lines = GetDIBits(
            mem.0,
            bmp_guard.0,
            0,
            h as u32,
            Some(data.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        if lines == 0 {
            return Err(BuddyError::Capture("GDI fallback: GetDIBits returned 0".into()));
        }
        // GDI BitBlt leaves alpha undefined/0 on many surfaces.
        for px in data.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Ok(Bgra {
            width: w as u32,
            height: h as u32,
            data,
        })
    }
}
