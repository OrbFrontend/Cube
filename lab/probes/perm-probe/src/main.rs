//! Read-only probe: reports which TCC permissions the *responsible process*
//! (the terminal that launched us) holds. Never prompts, never posts events.
use std::ffi::c_void;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateSystemWide() -> *const c_void;
}
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: *const c_void);
}

fn main() {
    unsafe {
        println!("accessibility (AXIsProcessTrusted): {}", AXIsProcessTrusted());
        println!("screen recording (CGPreflightScreenCaptureAccess): {}", CGPreflightScreenCaptureAccess());
        println!("post events (CGPreflightPostEventAccess): {}", CGPreflightPostEventAccess());
        println!("listen events (CGPreflightListenEventAccess): {}", CGPreflightListenEventAccess());
        let sw = AXUIElementCreateSystemWide();
        println!("AXUIElementCreateSystemWide non-null: {}", !sw.is_null());
        if !sw.is_null() { CFRelease(sw); }
    }
}
