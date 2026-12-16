//! The few requests the app makes: cover art from Steam, Proton builds from GitHub.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

fn get(url: &str, limit: Option<Duration>) -> Result<ureq::Body, String> {
    let config = ureq::Agent::config_builder()
        .user_agent("gameui")
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(limit)
        .build();
    let response = ureq::Agent::new_with_config(config).get(url).call();
    response.map(|r| r.into_body()).map_err(|e| format!("{url}: {e}"))
}

const SHORT: Option<Duration> = Some(Duration::from_secs(30));

pub fn bytes(url: &str) -> Result<Vec<u8>, String> {
    get(url, SHORT)?.read_to_vec().map_err(|e| format!("{url}: {e}"))
}

pub fn text(url: &str) -> Result<String, String> {
    get(url, SHORT)?.read_to_string().map_err(|e| format!("{url}: {e}"))
}

pub fn json(url: &str) -> Result<Value, String> {
    serde_json::from_str(&text(url)?).map_err(|e| format!("{url}: {e}"))
}

/// For large files: as long as it takes. Tells `progress` how many bytes are there so far.
pub fn download(url: &str, to: &Path, progress: &mut dyn FnMut(u64)) -> Result<(), String> {
    let mut body = get(url, None)?;
    let mut file = File::create(to).map_err(|e| e.to_string())?;
    copy(&mut body.as_reader(), &mut file, progress).map_err(|e| format!("{url}: {e}"))
}

fn copy(from: &mut impl Read, to: &mut impl Write, progress: &mut dyn FnMut(u64)) -> io::Result<()> {
    let (mut buffer, mut done) = (vec![0; 256 * 1024], 0);
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                to.write_all(&buffer[..n])?;
                done += n as u64;
                progress(done);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Escapes text for use in a URL's query.
pub fn escape(text: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    text.bytes().map(|b| if plain(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copying_tells_how_far_it_is() {
        let from = vec![7_u8; 600_000];
        let (mut to, mut told) = (Vec::new(), Vec::new());
        copy(&mut from.as_slice(), &mut to, &mut |done| told.push(done)).unwrap();
        assert_eq!(to, from);
        assert!(told.len() > 1 && told.is_sorted() && told.last() == Some(&600_000));
    }
}
