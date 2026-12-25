use std::time::{Duration, Instant};

use crate::types::{ReviewRequest, RiskCategory};

use super::{CLICK_GUARD_MS, SCROLL_CHAR_THRESHOLD, SCROLL_LINE_THRESHOLD};

/// Natural-language approval copy derived strictly from OS-verified fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewCopy {
    pub title: String,
    pub subtitle: String,
    pub yes_label: String,
    pub no_label: String,
    pub hint: String,
}

/// Formats natural Vietnamese approval text from OS facts without inventing unverified claims.
pub fn format_review_copy(req: &ReviewRequest) -> ReviewCopy {
    let verb = crate::safety::escape_visible(&req.action_verb);
    let app = crate::safety::escape_visible(&req.front_app);
    let target = crate::safety::escape_visible(&req.target_name);
    let reason = crate::safety::escape_visible(&req.reason);

    let (title, no_label) = match req.category {
        RiskCategory::Money => ("Xác nhận thanh toán hoặc mua hàng?", "Giữ lại"),
        RiskCategory::Delete => ("Xác nhận xóa mục hoặc nội dung này?", "Giữ lại"),
        RiskCategory::SendMessage => ("Xác nhận gửi hoặc đăng nội dung này?", "Không gửi"),
        RiskCategory::InstallOrSystem => ("Chạy hoặc áp dụng thay đổi hệ thống?", "Không chạy"),
        RiskCategory::Credentials => ("Cho phép bước đăng nhập hoặc thông tin mật?", "Hủy"),
        RiskCategory::CloseWindow => ("Đóng cửa sổ hoặc thẻ này?", "Giữ nguyên"),
        RiskCategory::ShellDestructive => ("Lệnh hệ thống bị chặn", "Hủy"),
        RiskCategory::ExternalTainted => ("Cho phép hành động từ nội dung ngoài?", "Từ chối"),
        RiskCategory::ProtectedApp => ("Hành động trên ứng dụng được bảo vệ bị chặn", "Hủy"),
        RiskCategory::HardDeny => ("Hành động không an toàn bị chặn", "Hủy"),
        RiskCategory::None => ("Xác nhận thực hiện hành động này?", "Hủy"),
    };

    let target_part = if target.is_empty() || target == app {
        String::new()
    } else {
        format!(" · {target}")
    };
    let app_part = if app.is_empty() {
        verb.clone()
    } else {
        format!("{verb} trong {app}")
    };
    let subtitle = if reason.is_empty() {
        format!("{app_part}{target_part}")
    } else {
        format!("{app_part}{target_part} — {reason}")
    };

    let hint = if req.spoken_allowed {
        format!("Nói \"Cho phép\" hoặc \"{no_label}\" · Tab chuyển nút · Esc dừng")
    } else {
        "Nhấn Cho phép · Không duyệt bằng giọng nói · Tab chuyển · Esc dừng".to_string()
    };

    ReviewCopy {
        title: title.to_string(),
        subtitle,
        yes_label: "Cho phép".to_string(),
        no_label: no_label.to_string(),
        hint,
    }
}

/// Returns whether the escaped payload requires scroll-to-end acknowledgement before Allow.
pub fn payload_requires_scroll(escaped_text: &str, overflows_viewport: bool) -> bool {
    overflows_viewport
        || escaped_text.chars().count() > SCROLL_CHAR_THRESHOLD
        || escaped_text.lines().count() > SCROLL_LINE_THRESHOLD
}

/// Pure, unit-testable consent gate enforcing the 400 ms click guard, scroll-to-end, and timeout.
#[derive(Debug, Clone)]
pub struct ConsentGate {
    pub shown_at: Instant,
    pub click_guard: Duration,
    pub timeout: Duration,
    pub requires_scroll: bool,
    pub scroll_complete: bool,
}

impl ConsentGate {
    pub fn new(shown_at: Instant, requires_scroll: bool, timeout: Duration) -> Self {
        Self {
            shown_at,
            click_guard: Duration::from_millis(CLICK_GUARD_MS),
            timeout,
            requires_scroll,
            scroll_complete: !requires_scroll,
        }
    }

    pub fn mark_scrolled_to_end(&mut self) {
        self.scroll_complete = true;
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.shown_at) >= self.timeout
    }

    pub fn can_allow(&self, now: Instant) -> bool {
        !self.is_expired(now)
            && now.saturating_duration_since(self.shown_at) >= self.click_guard
            && (!self.requires_scroll || self.scroll_complete)
    }

    pub fn try_allow(&self, now: Instant) -> bool {
        self.can_allow(now)
    }

    pub fn remaining_ms(&self, now: Instant) -> u64 {
        self.timeout
            .saturating_sub(now.saturating_duration_since(self.shown_at))
            .as_millis() as u64
    }
}
