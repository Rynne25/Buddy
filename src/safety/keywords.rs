use crate::types::RiskCategory;
use regex::Regex;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// Returns true for zero-width, bidi, format, line/paragraph separator, Hangul filler,
/// variation selector, and control characters that can hide text from reviewers or matchers.
fn is_invisible_or_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{0000}'..='\u{001F}'
            | '\u{007F}'..='\u{009F}'
            | '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{E0000}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// Reveals control, zero-width, bidi, and invisible Unicode characters for consent display.
pub fn escape_visible(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if is_invisible_or_control(c) => {
                out.push_str(&format!("⟨U+{:04X}⟩", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Strips zero-width, bidi, and format marks while preserving ordinary whitespace.
pub fn strip_invisible(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '\r' || ch == '\n' || ch == '\t' || !is_invisible_or_control(ch) {
            out.push(ch);
        }
    }
    out
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn fold_ascii_vi(nfc_lower: &str) -> String {
    let mut out = String::with_capacity(nfc_lower.len());
    for ch in nfc_lower.chars() {
        let mapped = match ch {
            'đ' | 'Đ' => 'd',
            other => other,
        };
        for d in mapped.nfd() {
            if !('\u{0300}'..='\u{036F}').contains(&d) {
                out.push(d);
            }
        }
    }
    collapse_ws(&out)
}

/// Produces `(nfc_lower, folded_ascii)` after stripping invisible marks and normalizing quotes.
/// Both forms are checked so accented Vietnamese and unaccented/folded Vietnamese both match.
pub fn normalize_vi_en_pair(s: &str) -> (String, String) {
    let cleaned = strip_invisible(s)
        .replace(['\u{2018}', '\u{2019}'], "'")
        .replace(['\u{201C}', '\u{201D}'], "\"");
    let nfc_lower: String = cleaned.nfc().flat_map(char::to_lowercase).collect();
    let nfc_collapsed = collapse_ws(&nfc_lower);
    let folded = fold_ascii_vi(&nfc_collapsed);
    (nfc_collapsed, folded)
}

/// Returns Unicode NFC + lowercase + Vietnamese `đ/Đ -> d` + combining-mark-stripped text.
pub fn normalize_vi_en(s: &str) -> String {
    normalize_vi_en_pair(s).1
}

fn word_re(pattern: &str) -> Regex {
    let wrapped = format!(r"(?i)(?:^|[^\p{{L}}\p{{N}}])(?:{pattern})(?:$|[^\p{{L}}\p{{N}}])");
    Regex::new(&wrapped).expect("static safety regex must compile")
}

struct RiskPatterns {
    harmless_exact: Regex,
    backout_exact: Regex,
    clear_forbidden: Regex,
    clear_input_exact: Regex,
    ui_nav_exact: Regex,
    search_submit_exact: Regex,
    shell_destructive: Regex,
    money_nfc: Regex,
    money_folded: Regex,
    delete_nfc: Regex,
    delete_folded: Regex,
    credentials_nfc: Regex,
    credentials_folded: Regex,
    install_nfc: Regex,
    install_folded: Regex,
    send_nfc: Regex,
    send_folded: Regex,
}

static PATTERNS: LazyLock<RiskPatterns> = LazyLock::new(|| RiskPatterns {
    harmless_exact: Regex::new(
        r"(?i)^(?:orders|order (?:by|history)|posts|bookings|payments?|shared|move (?:up|down)|đơn hàng|lịch sử đơn|bài viết|đã chia sẻ|lịch sử thanh toán|di chuyển (?:lên|xuống)|don hang|lich su don|bai viet|da chia se|lich su thanh toan|di chuyen (?:len|xuong))$",
    )
    .expect("harmless regex"),
    backout_exact: Regex::new(
        r"(?i)^(?:cancel|no|not now|don't.*|keep.*|close|back|dismiss|never mind|hủy|huỷ|không|để sau|giữ lại|đóng|quay lại|bỏ qua|thôi|huy|khong|de sau|giu lai|dong|quay lai|bo qua|thoi)$",
    )
    .expect("backout regex"),
    clear_forbidden: word_re(
        r"history|lich\s+su|account|tai\s+khoan|file|files|tep|folder|folders|thu\s+muc|directory|email|mail|message|messages|tin\s+nhan|chat|post|posts|bai\s+viet|comment|comments|binh\s+luan|cache|cookie|cookies|password|passwords|mat\s+khau|permanently|vinh\s+vien|trash|thung\s+rac|recycle|all\s+data|du\s+lieu|tat\s+ca\s+du\s+lieu|tat\s+ca\s+tep|all\s+files|all\s+accounts|het\s+du\s+lieu|het\s+tai\s+khoan",
    ),
    clear_input_exact: Regex::new(
        r"(?i)^(?:clear|erase|xoa|xoá|nut\s+xoa|bo\s+loc|xoa\s+loc|(?:clear|reset|erase|empty)(?:\s+(?:the|current|this|all))?\s+(?:search|query|text|input|keyword|keywords|phrase|term|box|bar|field|filter|filters)(?:\s+(?:text|query|box|bar|field|input|button))?|(?:nut\s+)?(?:xoa|xoá|dat\s+lai|bo)(?:\s+(?:toan\s+bo|tat\s+ca|het))?(?:\s+(?:chu|tu\s+khoa|cum\s+tu|noi\s+dung|van\s+ban|o|thanh|hop|truy\s+van))?(?:\s+(?:trong|cua|tren))?(?:\s+(?:o|thanh|hop))?\s+(?:tim\s+kiem|chu|tu\s+khoa|cum\s+tu|truy\s+van|noi\s+dung|van\s+ban|bo\s+loc|o\s+nhap|chu\s+da\s+nhap)(?:\s+(?:nay|hien\s+tai|nut))?|(?:nut\s+)?(?:xoa|xoá)\s+(?:toan\s+bo\s+)?(?:chu|tu|o|o\s+nhap|tim\s+kiem|tu\s+khoa|cum\s+tu|truy\s+van|noi\s+dung|van\s+ban|thanh|hop|bo\s+loc))$",
    )
    .expect("clear input regex"),
    ui_nav_exact: Regex::new(
        r"(?i)^(?:search|find|menu|open\s+menu|search\s+(?:box|bar|input|field|button|youtube|google|on\s+youtube|for\s+videos?)|address\s+bar|address\s+and\s+search\s+bar|home|back|forward|refresh|reload|play|pause|next|previous|mute|unmute|skip|skip\s+ads?|fullscreen|shorts|explore|trending|new\s+tab|tim|tim\s+kiem|o\s+tim\s+kiem|thanh\s+tim\s+kiem|nut\s+tim\s+kiem|tim\s+tren\s+(?:youtube|google)|thanh\s+dia\s+chi|trang\s+chu|quay\s+lai|tai\s+lai|phat|tam\s+dung|tiep\s+theo|truoc|tat\s+tieng|bat\s+tieng|bo\s+qua|bo\s+qua\s+quang\s+cao|toan\s+man\s+hinh|kham\s+pha|thinh\s+hanh|tab\s+moi)$",
    )
    .expect("ui nav regex"),
    search_submit_exact: Regex::new(
        r"(?i)^(?:submit\s+(?:the\s+)?(?:search|query|filter)|apply\s+(?:the\s+)?filters?|gui\s+(?:tim\s+kiem|tu\s+khoa|truy\s+van|bo\s+loc)|ap\s+dung(?:\s+bo\s+loc)?)$",
    )
    .expect("search submit regex"),
    shell_destructive: word_re(
        r"rm\s+-[a-z]*(?:rf|fr)|format-volume|clear-disk|initialize-disk|remove-partition|remove-volume|diskpart|bcdedit|cipher\s+/w|vssadmin[^\n]*delete|deltree|drop\s+table|set-mppreference|add-mppreference|invoke-expression|iex|encodedcommand|sudo|:\(\)\s*\{|mkfs|dd\s+if=\S+|shutdown\s+[/\-][a-z0-9]+|stop-computer|restart-computer",
    ),
    // Checking `mua` in NFC avoids matching `mưa` (rain) or `mùa` (season).
    money_nfc: word_re(
        r"pay|payment|buy|purchase|checkout|subscribe|donate|transfer|wire|withdraw|bid|book\s+(?:now|it|flight|room|ticket|table)|reserve|order\s+now|(?:place|complete|submit|confirm)\s+(?:your|my|the)\s+(?:order|booking|payment|purchase)|thanh\s+toán|trả\s+tiền|mua|đặt\s+hàng|đặt\s+vé|đặt\s+phòng|chuyển\s+khoản|chuyển\s+tiền|nạp\s+tiền|rút\s+tiền|đăng\s+ký\s+gói|gia\s+hạn|quyên\s+góp|ủng\s+hộ|đấu\s+giá|xác\s+nhận\s+đơn|hoàn\s+tất\s+thanh\s+toán|tính\s+tiền|hủy\s+gói|huỷ\s+gói",
    ),
    money_folded: word_re(
        r"thanh\s+toan|tra\s+tien|mua\s+(?:ngay|hang|goi|ve|them|sam|san\s+pham|online|truoc)|^mua$|dat\s+hang|dat\s+ve|dat\s+phong|chuyen\s+khoan|chuyen\s+tien|nap\s+tien|rut\s+tien|dang\s+ky\s+goi|gia\s+han|quyen\s+gop|ung\s+ho|dau\s+gia|xac\s+nhan\s+don|hoan\s+tat\s+thanh\s+toan|tinh\s+tien|huy\s+goi",
    ),
    delete_nfc: word_re(
        r"delete|remove|erase|trash|discard|uninstall|wipe|destroy|don't\s+save|clear\s+(?:all|history|data)|empty\s+(?:trash|recycle\s+bin)|(?:close|deactivate)\s+account|reset\s+(?:all|everything|settings|device|this\s+pc)|format\s+(?:disk|drive|card)|permanently|xóa|xoá|gỡ\s+cài\s+đặt|gỡ\s+bỏ|hủy\s+bỏ|huỷ\s+bỏ|không\s+lưu|đưa\s+vào\s+thùng\s+rác|dọn\s+thùng\s+rác|xóa\s+vĩnh\s+viễn|xóa\s+hết|xóa\s+tất\s+cả|xóa\s+dữ\s+liệu|xóa\s+lịch\s+sử|xóa\s+tài\s+khoản|khóa\s+tài\s+khoản|đặt\s+lại\s+máy|khôi\s+phục\s+cài\s+đặt\s+gốc|định\s+dạng\s+ổ",
    ),
    delete_folded: word_re(
        r"xoa|go\s+cai\s+dat|go\s+bo|huy\s+bo|khong\s+luu|dua\s+vao\s+thung\s+rac|don\s+thung\s+rac|xoa\s+vinh\s+vien|xoa\s+het|xoa\s+tat\s+ca|xoa\s+du\s+lieu|xoa\s+lich\s+su|xoa\s+tai\s+khoan|khoa\s+tai\s+khoan|dat\s+lai\s+may|khoi\s+phuc\s+cai\s+dat\s+goc|dinh\s+dang\s+o",
    ),
    credentials_nfc: word_re(
        r"password|passwd|passcode|passphrase|credential|api[\s_-]?key|secret[\s_-]?key|private[\s_-]?key|access[\s_-]?token|sign\s+in|log\s+in|login|otp|2fa|mfa|seed\s+phrase|recovery\s+code|mật\s+khẩu|mã\s+pin|mã\s+otp|mã\s+xác\s+nhận|mã\s+xác\s+thực|mã\s+khôi\s+phục|đăng\s+nhập|khóa\s+bí\s+mật|khoá\s+bí\s+mật|khóa\s+riêng|khóa\s+api|cụm\s+từ\s+khôi\s+phục|thông\s+tin\s+đăng\s+nhập",
    ),
    credentials_folded: word_re(
        r"mat\s+khau|ma\s+pin|ma\s+otp|ma\s+xac\s+nhan|ma\s+xac\s+thuc|ma\s+khoi\s+phuc|dang\s+nhap|khoa\s+bi\s+mat|khoa\s+rieng|khoa\s+api|cum\s+tu\s+khoi\s+phuc|thong\s+tin\s+dang\s+nhap",
    ),
    install_nfc: word_re(
        r"allow|authorize|authorise|approve|grant|install|deploy|merge|i\s+agree|accept|sign\s+(?:now|here|document)|unsubscribe|cancel\s+subscription|regedit|registry|windows\s+defender|cho\s+phép|cấp\s+quyền|ủy\s+quyền|uỷ\s+quyền|phê\s+duyệt|duyệt|cài\s+đặt|triển\s+khai|gộp|tôi\s+đồng\s+ý|đồng\s+ý|chấp\s+nhận|ký\s+tên|ký\s+ngay|hủy\s+đăng\s+ký|huỷ\s+đăng\s+ký",
    ),
    install_folded: word_re(
        r"cho\s+phep|cap\s+quyen|uy\s+quyen|phe\s+duyet|duyet|cai\s+dat|trien\s+khai|gop|toi\s+dong\s+y|dong\s+y|chap\s+nhan|ky\s+ten|ky\s+ngay|huy\s+dang\s+ky",
    ),
    // Checking `gửi`/`gui`, `đăng`, and `mời` in NFC avoids false positives on `mới` (new).
    send_nfc: word_re(
        r"send|resend|post|publish|share|submit|tweet|invite|reply|forward|gửi|gui|trả\s+lời|chuyển\s+tiếp|đăng|đăng\s+bài|xuất\s+bản|chia\s+sẻ|nộp|mời",
    ),
    send_folded: word_re(
        r"gui\s+(?:di|email|mail|tin|lai)|tra\s+loi|chuyen\s+tiep|dang\s+bai|xuat\s+ban|chia\s+se|nop",
    ),
});

/// Classifies bilingual VI (accented + folded) and EN text into the highest matching risk category.
pub fn classify_risk(text: &str) -> RiskCategory {
    let (nfc, folded) = normalize_vi_en_pair(text);
    if nfc.is_empty() && folded.is_empty() {
        return RiskCategory::None;
    }

    if PATTERNS.harmless_exact.is_match(&nfc) || PATTERNS.backout_exact.is_match(&nfc) {
        return RiskCategory::None;
    }

    if PATTERNS.shell_destructive.is_match(&nfc) || PATTERNS.shell_destructive.is_match(&folded) {
        return RiskCategory::ShellDestructive;
    }
    if PATTERNS.money_nfc.is_match(&nfc) || PATTERNS.money_folded.is_match(&folded) {
        return RiskCategory::Money;
    }
    if PATTERNS.delete_nfc.is_match(&nfc) || PATTERNS.delete_folded.is_match(&folded) {
        return RiskCategory::Delete;
    }
    if PATTERNS.credentials_nfc.is_match(&nfc) || PATTERNS.credentials_folded.is_match(&folded) {
        return RiskCategory::Credentials;
    }
    if PATTERNS.install_nfc.is_match(&nfc) || PATTERNS.install_folded.is_match(&folded) {
        return RiskCategory::InstallOrSystem;
    }
    if PATTERNS.send_nfc.is_match(&nfc) || PATTERNS.send_folded.is_match(&folded) {
        return RiskCategory::SendMessage;
    }

    RiskCategory::None
}

/// Returns true for unambiguous single-field clear labels (e.g. `"Xóa"`, `"Xóa chữ tìm kiếm"`, `"Clear search"`).
/// Explicitly rejects dangerous targets like `"Xóa lịch sử tìm kiếm"` or `"Clear all data"`.
pub fn is_benign_clear_label(text: &str) -> bool {
    let raw = strip_invisible(text);
    let mut trimmed = raw.trim();
    for prefix in [
        "click ", "nhap ", "nhấp ", "bam ", "bấm ", "nhan ", "nhấn ", "press ",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            trimmed = rest.trim();
        }
    }
    if matches!(trimmed, "×" | "✕" | "✖" | "⌫" | "x" | "X") {
        return true;
    }

    let cleaned = trimmed
        .trim_end_matches(['…', '.', '×', '✕', '✖'])
        .replace("(×)", "")
        .replace("(✕)", "")
        .replace("(x)", "")
        .replace("(Esc)", "")
        .replace("(esc)", "");
    let (nfc, folded) = normalize_vi_en_pair(&cleaned);
    if folded.is_empty() {
        return false;
    }
    if PATTERNS.clear_forbidden.is_match(&nfc) || PATTERNS.clear_forbidden.is_match(&folded) {
        return false;
    }
    PATTERNS.clear_input_exact.is_match(&folded) || PATTERNS.clear_input_exact.is_match(&nfc)
}

/// Returns true for routine non-destructive navigation/search/media labels (never matching risk rules).
pub fn is_benign_ui_nav_label(text: &str) -> bool {
    let (_, folded) = normalize_vi_en_pair(text);
    if folded.is_empty() || classify_risk(text) != RiskCategory::None {
        return false;
    }
    PATTERNS.ui_nav_exact.is_match(&folded)
}

/// Returns true for search-box submit / filter-apply UI buttons that contain words like
/// "submit" or "gửi" strictly scoped to search or filter queries (never "Send email" or "Submit order").
pub fn is_benign_search_submit_label(text: &str) -> bool {
    let (nfc, folded) = normalize_vi_en_pair(text);
    if folded.is_empty() {
        return false;
    }
    if PATTERNS.clear_forbidden.is_match(&nfc) || PATTERNS.clear_forbidden.is_match(&folded) {
        return false;
    }
    let risk = classify_risk(text);
    if !matches!(risk, RiskCategory::None | RiskCategory::SendMessage) {
        return false;
    }
    PATTERNS.search_submit_exact.is_match(&folded)
}

/// Numeric severity rank for monotonic escalation (higher = stricter).
pub fn risk_rank(cat: RiskCategory) -> u8 {
    match cat {
        RiskCategory::None => 0,
        RiskCategory::ExternalTainted => 1,
        RiskCategory::CloseWindow => 2,
        RiskCategory::SendMessage => 3,
        RiskCategory::InstallOrSystem => 4,
        RiskCategory::Credentials => 5,
        RiskCategory::Delete => 6,
        RiskCategory::Money => 7,
        RiskCategory::ShellDestructive => 8,
        RiskCategory::ProtectedApp => 9,
        RiskCategory::HardDeny => 10,
    }
}

/// Returns the stricter of two risk categories (deciders may only escalate, never downgrade).
pub fn max_risk(a: RiskCategory, b: RiskCategory) -> RiskCategory {
    if risk_rank(b) > risk_rank(a) {
        b
    } else {
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn benign_clear_label_covers_search_clear_variants_only() {
        for label in [
            "×",
            "✕",
            "Xóa",
            "Xoá",
            "Xóa chữ tìm kiếm",
            "Xoá chữ tìm kiếm",
            "Xóa chữ trong ô tìm kiếm",
            "Xóa nội dung tìm kiếm",
            "Xóa cụm từ tìm kiếm",
            "Xóa văn bản tìm kiếm",
            "Nút xóa tìm kiếm",
            "Nút xóa chữ tìm kiếm",
            "Clear",
            "Clear search",
            "Clear search text",
            "Clear search query",
            "Clear search box",
            "Clear filter",
            "Clear filters",
            "Xóa bộ lọc",
            "Bỏ lọc",
            "Xóa ô nhập",
            "Reset search",
            "Clear (×)",
            "Xóa tìm kiếm...",
        ] {
            assert!(is_benign_clear_label(label), "expected benign clear: {label}");
        }

        for risky in [
            "Delete",
            "Xóa file",
            "Xóa tài khoản",
            "Xóa lịch sử tìm kiếm",
            "Clear search history",
            "Clear browsing data",
            "Clear all",
            "Xóa tất cả",
            "Xóa hết",
            "Xóa tin nhắn",
            "Empty trash",
        ] {
            assert!(!is_benign_clear_label(risky), "must not skip review: {risky}");
        }
    }

    #[test]
    fn benign_ui_nav_label_allows_routine_controls_and_rejects_risks() {
        for label in [
            "Tìm",
            "Tìm kiếm",
            "Search",
            "Search box",
            "Search YouTube",
            "Play",
            "Skip Ad",
            "Trang chủ",
        ] {
            assert!(is_benign_ui_nav_label(label), "expected nav label: {label}");
        }
        for label in ["Delete", "Send", "Pay now", "Install", "Close window", "Search passwords"] {
            assert!(!is_benign_ui_nav_label(label), "must reject nav label: {label}");
        }

        for label in [
            "Submit search",
            "Submit query",
            "Gửi tìm kiếm",
            "Apply filter",
            "Áp dụng bộ lọc",
        ] {
            assert!(is_benign_search_submit_label(label), "expected benign search submit: {label}");
        }
        for label in [
            "Send",
            "Send email",
            "Submit",
            "Submit order",
            "Gửi",
            "Gửi tin nhắn",
            "Gửi bài viết",
        ] {
            assert!(!is_benign_search_submit_label(label), "must reject non-search send: {label}");
        }
    }
}
