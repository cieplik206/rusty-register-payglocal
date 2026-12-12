use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::var_os("RUST_MIN_STACK").is_none() {
        // SAFETY: nothing else runs yet; the runtime and its threads start in `run()`.
        unsafe { std::env::set_var("RUST_MIN_STACK", "8388608") };
    }

    app::configure().run()
}
