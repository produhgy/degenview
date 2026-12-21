//! The wall clock, in the one unit the app stores and compares times in.

/// Milliseconds since the Unix epoch; 0 on a clock set before 1970.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// A file's time (`Metadata::modified`) as the app's `SystemTime`. They are one type on native
/// targets; the browser build's clock is the page's (crates/web-std), and std's file times are its
/// own type there.
#[cfg(not(target_arch = "wasm32"))]
pub fn file_time(time: std::time::SystemTime) -> std::time::SystemTime {
    time
}

#[cfg(target_arch = "wasm32")]
pub fn file_time(time: std::real_time::SystemTime) -> std::time::SystemTime {
    std::real_time::to_page_time(time)
}
