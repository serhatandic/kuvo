//! The engine's settings file as Settings says it: a file that can't be read names the system's
//! reason by its code, as Node names it ("EISDIR"), never by its number.

use kuvo_services::config::{SettingsRead, read_settings_file};

#[cfg(unix)]
#[test]
fn a_settings_file_that_cant_be_read_names_the_reason_by_its_code() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("opencode.json");
    std::fs::create_dir(&file).unwrap();
    let SettingsRead::Problem(problem) = read_settings_file(&file) else {
        panic!("a folder isn't a settings file");
    };
    assert_eq!(problem, "It couldn't be read, so Kuvo Code leaves it alone (EISDIR).");
}

#[test]
fn invalid_utf8_in_engine_settings_is_reported_in_plain_words() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("opencode.json");
    std::fs::write(&file, [0xff]).unwrap();
    let SettingsRead::Problem(problem) = read_settings_file(&file) else {
        panic!("invalid settings");
    };
    assert_eq!(problem, "It isn't plain JSON, so Kuvo Code leaves it alone. (Comments aren't supported here.)");
}
