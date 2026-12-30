//! `flash driver <android|ios> [device]`: controls a screen over standard
//! input and output. `docs/drivers.md` describes the messages.

mod android;
mod ios;

/// Serves requests until standard input ends.
pub fn serve(kind: &str, device: Option<&str>) -> Result<(), String> {
    match kind {
        "android" => android::serve(device),
        "ios" => ios::serve(device),
        k => Err(format!("unknown driver `{k}`; use `android` or `ios`")),
    }
}
