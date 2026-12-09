//! Open a browser without putting the long-lived owner credential in a URL.
use serde::Serialize;
use server_contract::operator::{ErrorBody, ErrorCode, Meta};

use super::{client::Answer, discovery, output::Human};

#[derive(Serialize)]
pub(crate) struct WebOpened {
    pub url: String,
    pub expires_in: u64,
}

impl Human for WebOpened {
    fn human(&self) -> String {
        self.url.clone()
    }
}

pub(crate) fn open(print_url: bool) -> Result<Answer<WebOpened>, ErrorBody> {
    let target = discovery::locate()?;
    let token = target.owner_token().ok_or_else(|| {
        ErrorBody::new(
            ErrorCode::Unauthorized,
            "Set CHRO_API_TOKEN for this server",
        )
    })?;
    let response = ureq::post(&format!("{}/auth/handoff", target.base_url()))
        .timeout(std::time::Duration::from_secs(10))
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(|err| {
            ErrorBody::new(
                ErrorCode::Internal,
                format!("Minting browser handoff: {err}"),
            )
        })?;
    let response: serde_json::Value = response.into_json().map_err(|err| {
        ErrorBody::new(
            ErrorCode::Internal,
            format!("Reading browser handoff: {err}"),
        )
    })?;
    let handoff = response["token"].as_str().ok_or_else(|| {
        ErrorBody::new(ErrorCode::Internal, "Server did not return a handoff token")
    })?;
    let url = format!("{}/auth/handoff?token={handoff}", target.base_url());
    if !print_url {
        open::that(&url).map_err(|err| {
            ErrorBody::new(ErrorCode::Internal, format!("Opening browser: {err}"))
        })?;
    }
    Ok(Answer {
        result: WebOpened {
            url,
            expires_in: 60,
        },
        meta: Meta::local(),
    })
}
