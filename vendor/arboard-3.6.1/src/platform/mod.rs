#[cfg(all(unix, not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))))]
mod linux;
#[cfg(all(
	unix,
	not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
))]
pub use linux::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(target_os = "macos")]
mod osx;
#[cfg(target_os = "macos")]
pub use osx::*;

#[cfg(any(
	test,
	all(unix, not(any(target_os = "macos", target_os = "android", target_os = "emscripten")))
))]
mod x11_incr;

#[cfg(all(feature = "image-data", not(target_os = "macos")))]
mod pasted_image;
