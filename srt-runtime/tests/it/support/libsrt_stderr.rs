/// Every stderr line the `srt-live-transmit` started on `port` printed so far,
/// for a failing test to print: the CI log is all a later reader has.
fn libsrt_stderr(port: u16) -> String {
    let logs = LIBSRT_STDERR
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    logs.iter()
        .filter(|(p, _)| *p == port)
        .flat_map(|(_, lines)| lines.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}
