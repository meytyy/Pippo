// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(all(windows, feature = "vulkan"))]
mod delayload;

fn main() {
    // `pippo --whisper-worker`: the model process (see transcribe::worker).
    pippo_lib::transcribe::worker::run_if_worker();
    pippo_lib::run();
}
