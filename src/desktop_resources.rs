pub fn memory() -> Option<(u64, u64)> {
    let total = kibo::proxy::memory_guard::total_system_ram_bytes();
    let resident = kibo::proxy::memory_guard::effective_process_memory_bytes();
    (resident > 0 && total > 0).then_some((resident, total))
}

#[cfg(all(test, any(windows, target_os = "linux", target_os = "macos")))]
#[test]
fn reports_process_and_physical_bytes() {
    let (resident, total) = memory().expect("desktop memory counters");
    assert!(resident > 0 && total > 0);
}
