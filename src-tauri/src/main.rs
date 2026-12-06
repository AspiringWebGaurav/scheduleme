#![windows_subsystem = "windows"]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--guardian") {
        scheduleme_lib::guardian::run_guardian_mode(&args);
        return;
    }

    #[cfg(debug_assertions)]
    if args.iter().any(|a| a == "--test-worker") {
        scheduleme_lib::guardian::run_debug_test_worker(&args);
        return;
    }

    scheduleme_lib::run();
}
