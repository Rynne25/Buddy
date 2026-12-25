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
