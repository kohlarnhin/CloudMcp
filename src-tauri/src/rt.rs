//! Background tasks run on Tauri's runtime in the desktop app and on the ambient Tokio runtime in
//! the headless CLI, which has no Tauri.
use std::future::Future;

pub fn spawn<F>(future: F)
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    #[cfg(feature = "desktop")]
    tauri::async_runtime::spawn(future);
    #[cfg(not(feature = "desktop"))]
    tokio::spawn(future);
}
