//! Enforces two architectural invariants across production source files:
//! 1. All OS threads and Tokio runtimes/tasks originate from `resource_pool`.
//! 2. `kibo-desktop` installs `memory_guard::GuardedAllocator` as `#[global_allocator]`
//!    and initializes its budget at startup.

use std::path::{Path, PathBuf};

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn is_test_only_file(rel: &str) -> bool {
    rel.contains("/tests/")
        || rel.ends_with("/tests.rs")
        || rel.ends_with("_tests.rs")
        || rel.ends_with("workspace_tests.rs")
}

#[test]
fn all_production_threads_and_runtimes_originate_from_resource_pool() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect_rs_files(&manifest_dir.join("src"), &mut files);
    collect_rs_files(&manifest_dir.join("crates"), &mut files);

    let forbidden = [
        "std::thread::spawn(",
        "thread::spawn(",
        "std::thread::Builder::new(",
        "thread::Builder::new(",
        "scope.spawn(",
        "tokio::spawn(",
        "tokio::task::spawn_blocking(",
        "tokio::runtime::Builder::new_",
        "tokio::runtime::Runtime::new(",
    ];

    let mut violations = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(manifest_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "crates/kibo-core/src/resource_pool.rs" || is_test_only_file(&rel) {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut in_test_module = false;
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("#[cfg(test)]") {
                in_test_module = true;
            }
            if in_test_module || trimmed.starts_with("//") {
                continue;
            }
            for pat in forbidden {
                if trimmed.contains(pat) {
                    violations.push(format!("{rel}:{}: {trimmed}", idx + 1));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Found production thread/runtime spawns bypassing `resource_pool`:\n{}",
        violations.join("\n")
    );
}

#[test]
fn desktop_binary_installs_memory_guard_global_allocator() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let main_rs = std::fs::read_to_string(manifest_dir.join("crates/kibo-desktop/src/main.rs"))
        .expect("read crates/kibo-desktop/src/main.rs");
    assert!(
        main_rs.contains("#[global_allocator]")
            && main_rs.contains("kibo::proxy::memory_guard::GuardedAllocator"),
        "crates/kibo-desktop/src/main.rs must install memory_guard::GuardedAllocator as #[global_allocator]"
    );
    assert!(
        main_rs.contains("kibo::proxy::memory_guard::init_allocator_budget()"),
        "crates/kibo-desktop/src/main.rs must initialize memory_guard allocator budget at startup"
    );
}
