//! Source port of ui.RestartTest.
use kibo::ui::{
    restart::{arguments, cost},
    ui_scale::arguments_for,
};
use std::{ffi::OsString, path::absolute};

#[test]
fn restart_explains_the_effect_on_work() {
    let temp = cost("the new text size", true, true, false);
    assert!(temp.contains("the new text size") && temp.contains("will be lost"));
    assert!(!cost("x", true, false, false).contains("lost"));
    let disk = cost("the dark theme", false, true, false);
    assert!(disk.contains("saved first and opened again") && !disk.contains("lost"));
    assert!(cost("x", false, true, true).contains("scan is running"));
}
#[test]
fn reopen_the_current_file_and_keep_flags() {
    let path = absolute("work.kiborust").unwrap();
    let expected = [OsString::from("--debug"), path.clone().into_os_string()];
    assert_eq!(
        arguments(&["--debug".into()], Some(&path)).unwrap(),
        expected
    );
    for old in ["old.kiborust", "old.kiborust", "old.kiborust"] {
        assert_eq!(
            arguments(&[old.into(), "--debug".into()], Some(&path)).unwrap(),
            expected
        );
        assert!(arguments(&[old.into()], None).unwrap().is_empty());
    }
}
#[test]
fn replace_only_known_app_arguments() {
    let given = ["-Xmx1g", "-cp", "a:b", "kibo.ui.Main", "--debug"];
    assert_eq!(
        arguments_for(&given, &["--debug"], &["--debug", "/p.kiborust"]),
        [
            "-Xmx1g",
            "-cp",
            "a:b",
            "kibo.ui.Main",
            "--debug",
            "/p.kiborust"
        ]
    );
    assert_eq!(arguments_for(&[], &[], &["/p.kiborust"]), ["/p.kiborust"]);
    assert_eq!(
        arguments_for(&[], &["old.kiborust"], &["/p.kiborust"]),
        ["/p.kiborust"]
    );
    assert_eq!(
        arguments_for(&["--strange"], &["old.kiborust"], &["/p.kiborust"]),
        ["--strange"]
    );
}
