/// Ends this process at a named step of a send, as a crash would, where a test asks for it.
pub fn at(step: &str) {
    if std::env::var_os("KUVO_TEST_SEND_STOP").is_some_and(|asked| asked == step) {
        std::process::abort();
    }
}
