use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use zeroize::ZeroizeOnDrop;

#[derive(Deserialize, ZeroizeOnDrop)]
#[serde(transparent)]
struct Pin(String);

#[derive(Deserialize)]
pub struct Request {
    pin: Pin,
    #[serde(default)]
    pub name: String,
}

impl Request {
    pub fn parse(body: &[u8]) -> Result<Self> {
        ensure!(
            body.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{'),
            "Invalid PIN request"
        );
        let request: Self = serde_json::from_slice(body).context("Invalid PIN request")?;
        ensure!(
            valid_pin(request.pin()) && request.name.len() <= 320,
            "Invalid PIN request"
        );
        Ok(request)
    }

    pub fn pin(&self) -> &str {
        &self.pin.0
    }
}

pub fn valid_pin(pin: &str) -> bool {
    pin.len() == 4 && pin.bytes().all(|byte| byte.is_ascii_digit())
}
