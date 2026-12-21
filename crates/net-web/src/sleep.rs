//! Waiting on a thread that may wait. With wasm threads on (`+atomics`), std's sleep parks a Web
//! Worker as it parks a native thread. Without them there is one thread, the page's, which must
//! not wait at all: the blocking entry points then spin, and a host should drive
//! [`crate::feed::Feed`] from a timer instead (`web::spawn_feed`).

use std::time::Duration;

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
pub fn sleep(duration: Duration) {
    std::thread::sleep(duration);
}

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
pub fn sleep(duration: Duration) {
    let until = web_time::Instant::now() + duration;
    while web_time::Instant::now() < until {
        std::hint::spin_loop();
    }
}
