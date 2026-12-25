//! The stable computer label used by historical usage records. It is hashed before
//! it is stored in or shared with Insights.
use crate::machine;

pub fn identity(hostname: &str) -> String {
    match machine::number() {
        Some(number) if cfg!(target_os = "macos") => format!("mac:{number}"),
        Some(number) if !cfg!(windows) => format!("machine-id:{number}\n{hostname}"),
        _ => format!("host:{hostname}"),
    }
}
