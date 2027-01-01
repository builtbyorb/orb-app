Upstream Winit 0.30.13 from crates.io, licensed under Apache-2.0.

On Android, the native destroy event exits the event loop and allows the next Activity to start a new one in the same process. Android's NativeActivity waits for the old native entry point to return before it finishes teardown. Orb's single-task Activity prevents two live instances.

Upstream issue https://github.com/rust-windowing/winit/issues/4303
