//! Cadpad cloud API client: account, browser sign-in, the assistant endpoint
//! and image → CAD generation via cadpad-backend.
use crate::credentials::{Credentials, Secret};
use cadpad_core::{Error, Result};
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

/// Hosted Cadpad API. Override with `CADPAD_API_URL` for local development.
const UPSTREAM_API_URL: &str = "https://api.cadpad.app";
/// Hosted Cadpad site used for browser sign-in. Override with `CADPAD_AUTH_URL`.
const UPSTREAM_AUTH_URL: &str = "https://cadpad.app";

#[derive(Clone, Debug)]
struct Endpoints {
    base_url: String,
    auth_frontend_url: String,
}

impl Endpoints {
    fn resolve() -> Self {
        Self {
            base_url: env_url("CADPAD_API_URL", UPSTREAM_API_URL),
            auth_frontend_url: env_url("CADPAD_AUTH_URL", UPSTREAM_AUTH_URL),
        }
    }
}

pub(crate) fn assistant_endpoint() -> String {
    format!("{}/v1/chat/completions", Endpoints::resolve().base_url)
}

fn env_url(name: &str, fallback: &str) -> String {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| value.starts_with("http://") || value.starts_with("https://"))
        .unwrap_or_else(|| fallback.into())
}

#[derive(Clone, Deserialize, Debug)]
struct DeviceStartResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    interval: i64,
}

#[derive(Clone, Deserialize, Debug)]
struct DevicePollResponse {
    status: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct GenerationAsset {
    pub path: String,
    #[serde(default)]
    pub content_type: String,
    pub content_base64: String,
}

/// Runner-up ensemble result offered as a generation variant. The CadQuery
/// `source` wrapper is ignored by the app; only the geometry assets matter.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct GenerationAlternate {
    #[serde(default)]
    pub member: Option<String>,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub geometry_format: Option<String>,
    #[serde(default)]
    pub entry_point: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub assets: Vec<GenerationAsset>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct GenerationResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub geometry_format: Option<String>,
    #[serde(default)]
    pub entry_point: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub assets: Vec<GenerationAsset>,
    #[serde(default)]
    pub alternates: Vec<GenerationAlternate>,
    #[serde(default)]
    pub presented_order: Vec<String>,
    #[serde(default)]
    pub presentation_policy: Option<String>,
    #[serde(default)]
    pub experiment_cohort: Option<String>,
    #[serde(default)]
    pub presentation_version: Option<String>,
}

#[derive(Clone, Deserialize, Debug)]
struct JobResponse {
    id: String,
    status: String,
    #[serde(default)]
    result: Option<GenerationResult>,
    #[serde(default)]
    error: Option<String>,
}

impl JobResponse {
    fn generation_value(&self) -> Result<Value> {
        let result = self.result.as_ref().ok_or_else(|| {
            Error::domain("NETWORK_ERROR", "Succeeded job missing result")
        })?;
        // Match the backend's own fallback: options are `opt_0`, `opt_1`, … by position.
        let mut result = result.clone();
        result
            .option_id
            .get_or_insert_with(|| "opt_0".to_string());
        for (index, alternate) in result.alternates.iter_mut().enumerate() {
            alternate
                .option_id
                .get_or_insert_with(|| format!("opt_{}", index + 1));
        }
        let mut value = serde_json::to_value(&result).map_err(|error| {
            Error::domain("NETWORK_ERROR", format!("Invalid job result: {error}"))
        })?;
        if let Value::Object(map) = &mut value {
            map.insert("job_id".into(), Value::String(self.id.clone()));
        }
        Ok(value)
    }
}

pub struct CloudService {
    endpoints: Endpoints,
    credentials: Arc<dyn Credentials>,
    http: reqwest::Client,
    device_id: String,
}

pub(crate) const SESSION_EXPIRED_MESSAGE: &str =
    "Your Cadpad Cloud session expired. Sign in again.";

async fn wait_cancel(cancel: &mut tokio::sync::watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl CloudService {
    pub async fn open(credentials: Arc<dyn Credentials>) -> Result<Self> {
        Self::open_with_optional_dir(credentials, default_device_dir()).await
    }

    pub async fn open_with_data_dir(
        credentials: Arc<dyn Credentials>,
        data_dir: std::path::PathBuf,
    ) -> Result<Self> {
        Self::open_with_optional_dir(credentials, Some(data_dir)).await
    }

    async fn open_with_optional_dir(
        credentials: Arc<dyn Credentials>,
        data_dir: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        let device_id = tokio::task::spawn_blocking(move || {
            load_or_create_device_id(data_dir.as_deref())
        })
        .await
        .unwrap_or_else(|_| uuid::Uuid::new_v4().to_string());
        Ok(Self {
            endpoints: Endpoints::resolve(),
            credentials,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .map_err(|error| Error::domain("NETWORK_ERROR", error.to_string()))?,
            device_id,
        })
    }

    pub async fn settings(&self) -> Result<Value> {
        let credentials = self.credentials.clone();
        let configured =
            tokio::task::spawn_blocking(move || credentials.get().map(|key| key.is_some()))
                .await
                .map_err(|_| {
                    Error::domain(
                        "CREDENTIAL_UNAVAILABLE",
                        "Could not access the system keychain",
                    )
                })??;
        Ok(json!({
            "base_url": self.endpoints.base_url,
            "configured": configured,
            "credential_storage": "system_keychain",
        }))
    }

    /// Save a Cadpad API key (`cpd_…`) to the system keychain.
    async fn save_key(&self, api_key: String) -> Result<Value> {
        let secret = Secret::new(api_key)?;
        if !secret.expose().starts_with("cpd_") {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Cadpad API keys start with cpd_",
            ));
        }
        let credentials = self.credentials.clone();
        tokio::task::spawn_blocking(move || credentials.set(secret))
            .await
            .map_err(|_| Error::domain("CREDENTIAL_UNAVAILABLE", "Could not save the API key"))??;
        self.settings().await
    }

    /// Start browser login: open the Cadpad site, poll until an API key is minted.
    pub async fn sign_in_with_browser(&self) -> Result<Value> {
        let Endpoints {
            base_url,
            auth_frontend_url,
        } = self.endpoints.clone();
        let device_payload = json!({
            "device_id": self.device_id,
            "device_name": device_name(),
            "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            "app_version": env!("CARGO_PKG_VERSION"),
        });
        let response = self
            .http
            .post(format!("{base_url}/v1/auth/device"))
            .json(&device_payload)
            .send()
            .await
            .map_err(network)?;
        let status = response.status();
        let body = response.bytes().await.map_err(network)?;
        if !status.is_success() {
            return Err(api_error(status.as_u16(), &body));
        }
        let started: DeviceStartResponse = serde_json::from_slice(&body).map_err(|error| {
            Error::domain(
                "NETWORK_ERROR",
                format!("Invalid device login response: {error}"),
            )
        })?;
        let mut verification = started.verification_uri.trim().to_string();
        if verification.is_empty() {
            verification = format!(
                "{}/auth/desktop?code={}",
                auth_frontend_url.trim_end_matches('/'),
                started.user_code
            );
        }
        open_browser(&verification)?;

        let interval = if started.interval > 0 {
            Duration::from_secs(started.interval as u64)
        } else {
            Duration::from_secs(2)
        };
        let deadline = if started.expires_in > 0 {
            tokio::time::Instant::now() + Duration::from_secs(started.expires_in as u64)
        } else {
            tokio::time::Instant::now() + Duration::from_secs(600)
        };
        let poll = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|error| Error::domain("NETWORK_ERROR", error.to_string()))?;

        loop {
            if tokio::time::Instant::now() > deadline {
                return Err(Error::domain(
                    "TIMEOUT",
                    "Timed out waiting for browser sign-in. Try again from Settings.",
                ));
            }
            tokio::time::sleep(interval).await;
            let response = poll
                .get(format!("{base_url}/v1/auth/device/{}", started.device_code))
                .send()
                .await
                .map_err(network)?;
            let status = response.status();
            let body = response.bytes().await.map_err(network)?;
            if status.as_u16() == 404 {
                return Err(Error::domain(
                    "AUTH_FAILED",
                    "Login session expired. Start sign-in again from Settings.",
                ));
            }
            if !status.is_success() {
                return Err(api_error(status.as_u16(), &body));
            }
            let poll_body: DevicePollResponse = serde_json::from_slice(&body).map_err(|error| {
                Error::domain(
                    "NETWORK_ERROR",
                    format!("Invalid device poll response: {error}"),
                )
            })?;
            match poll_body.status.as_str() {
                "pending" => continue,
                "expired" => {
                    return Err(Error::domain(
                        "AUTH_FAILED",
                        "Login code expired. Start sign-in again from Settings.",
                    ));
                }
                "authorized" => {
                    let api_key = poll_body.api_key.ok_or_else(|| {
                        Error::domain("AUTH_FAILED", "Authorized response missing API key")
                    })?;
                    self.save_key(api_key).await?;
                    return Ok(json!({
                        "configured": true,
                        "user_code": started.user_code,
                        "account_id": poll_body.account_id,
                        "verification_uri": verification,
                    }));
                }
                other => {
                    return Err(Error::domain(
                        "NETWORK_ERROR",
                        format!("Unexpected device login status: {other}"),
                    ));
                }
            }
        }
    }

    pub async fn forget_key(&self) -> Result<()> {
        let credentials = self.credentials.clone();
        tokio::task::spawn_blocking(move || credentials.delete())
            .await
            .map_err(|_| {
                Error::domain(
                    "CREDENTIAL_UNAVAILABLE",
                    "Could not remove the API key from the system keychain",
                )
            })?
    }

    /// Signed-in account: profile (email, name) and credit balance from `GET /v1/account`.
    pub async fn account(&self) -> Result<Value> {
        let api_key = self.api_key().await?;
        let response = self
            .http
            .get(format!("{}/v1/account", self.endpoints.base_url))
            .header("Authorization", format!("Bearer {}", api_key.expose()))
            .send()
            .await
            .map_err(network)?;
        let status = response.status();
        let body = response.bytes().await.map_err(network)?;
        if !status.is_success() {
            return Err(self.response_error(status.as_u16(), &body).await);
        }
        serde_json::from_slice(&body).map_err(|error| {
            Error::domain(
                "NETWORK_ERROR",
                format!("Invalid account response: {error}"),
            )
        })
    }

    /// Signed-in devices for the current account from `GET /v1/account/devices`.
    pub async fn devices(&self) -> Result<Value> {
        let api_key = self.api_key().await?;
        let response = self
            .http
            .get(format!("{}/v1/account/devices", self.endpoints.base_url))
            .header("Authorization", format!("Bearer {}", api_key.expose()))
            .send()
            .await
            .map_err(network)?;
        let status = response.status();
        let body = response.bytes().await.map_err(network)?;
        if !status.is_success() {
            return Err(self.response_error(status.as_u16(), &body).await);
        }
        serde_json::from_slice(&body).map_err(|error| {
            Error::domain(
                "NETWORK_ERROR",
                format!("Invalid devices response: {error}"),
            )
        })
    }

    /// Revoke one signed-in device via `DELETE /v1/account/devices/{id}`.
    pub async fn revoke_device(&self, id: &str) -> Result<()> {
        let id = id.trim();
        if id.is_empty()
            || id.contains('/')
            || id.contains('?')
            || id.contains('#')
            || id.chars().any(char::is_control)
        {
            return Err(Error::domain("INVALID_PARAMETER", "Invalid device ID"));
        }
        let api_key = self.api_key().await?;
        let response = self
            .http
            .delete(format!("{}/v1/account/devices/{id}", self.endpoints.base_url))
            .header("Authorization", format!("Bearer {}", api_key.expose()))
            .send()
            .await
            .map_err(network)?;
        let status = response.status();
        let body = response.bytes().await.map_err(network)?;
        if !status.is_success() {
            return Err(self.response_error(status.as_u16(), &body).await);
        }
        Ok(())
    }

    /// Recent image→CAD jobs for the signed-in key, newest first.
    pub async fn image_history(&self) -> Result<Value> {
        let api_key = self.api_key().await?;
        let response = self
            .http
            .get(format!("{}/v1/image-to-cad/jobs", self.endpoints.base_url))
            .header("Authorization", format!("Bearer {}", api_key.expose()))
            .send()
            .await
            .map_err(network)?;
        let status = response.status();
        let body = response.bytes().await.map_err(network)?;
        if !status.is_success() {
            return Err(self.response_error(status.as_u16(), &body).await);
        }
        let payload: Value = serde_json::from_slice(&body).map_err(|error| {
            Error::domain(
                "NETWORK_ERROR",
                format!("Invalid history response: {error}"),
            )
        })?;
        Ok(payload.get("jobs").cloned().unwrap_or_else(|| json!([])))
    }

    /// Fetch one completed image→CAD job's generated geometry.
    pub async fn image_job(&self, job_id: &str) -> Result<Value> {
        let api_key = self.api_key().await?;
        let response = self
            .http
            .get(format!(
                "{}/v1/image-to-cad/jobs/{job_id}",
                self.endpoints.base_url
            ))
            .header("Authorization", format!("Bearer {}", api_key.expose()))
            .send()
            .await
            .map_err(network)?;
        let status = response.status();
        let body = response.bytes().await.map_err(network)?;
        if !status.is_success() {
            return Err(self.response_error(status.as_u16(), &body).await);
        }
        let job: JobResponse = serde_json::from_slice(&body).map_err(|error| {
            Error::domain(
                "NETWORK_ERROR",
                format!("Invalid job response: {error}"),
            )
        })?;
        match job.status.as_str() {
            "succeeded" => job.generation_value(),
            "failed" => Err(Error::domain(
                "GENERATION_FAILED",
                job.error.clone().unwrap_or_else(|| "Generation failed".into()),
            )),
            "cancelled" => Err(Error::domain("GENERATION_FAILED", "Generation was cancelled")),
            other => Err(Error::domain(
                "NETWORK_ERROR",
                format!("Generation is not finished: {other}"),
            )),
        }
    }

    /// Record the signed-in user's rating for one assistant response turn.
    pub async fn rate_chat_response(
        &self,
        conversation_id: &str,
        turn_id: &str,
        rating: i8,
    ) -> Result<Value> {
        let api_key = self.api_key().await?;
        let response = self
            .http
            .post(format!("{}/v1/chat/feedback", self.endpoints.base_url))
            .header("Authorization", format!("Bearer {}", api_key.expose()))
            .json(&json!({
                "conversation_id": conversation_id,
                "turn_id": turn_id,
                "rating": rating,
            }))
            .send()
            .await
            .map_err(network)?;
        let status = response.status();
        let body = response.bytes().await.map_err(network)?;
        if !status.is_success() {
            return Err(self.response_error(status.as_u16(), &body).await);
        }
        serde_json::from_slice(&body).map_err(|error| {
            Error::domain(
                "NETWORK_ERROR",
                format!("Invalid feedback response: {error}"),
            )
        })
    }

    /// Record which generated options the user preferred for one image→CAD job.
    /// `none_fit` marks that none of the options matched; `ranking` is then empty.
    pub async fn rate_image_job(
        &self,
        job_id: &str,
        ranking: Vec<String>,
        presented_order: Vec<String>,
        comment: Option<String>,
        none_fit: bool,
    ) -> Result<Value> {
        self.rate_image_job_detailed(
            job_id,
            ranking,
            presented_order,
            Vec::new(),
            Vec::new(),
            comment,
            none_fit,
        )
        .await
    }

    /// Record ranking plus client-local preview/unavailability reports. Preview
    /// failures are not treated as negative model judgments.
    pub async fn rate_image_job_detailed(
        &self,
        job_id: &str,
        ranking: Vec<String>,
        presented_order: Vec<String>,
        preview_failures: Vec<String>,
        unavailable_options: Vec<String>,
        comment: Option<String>,
        none_fit: bool,
    ) -> Result<Value> {
        let api_key = self.api_key().await?;
        let mut body = json!({
            "ranking": ranking,
            "presented_order": presented_order,
        });
        if !preview_failures.is_empty() {
            body["preview_failures"] = json!(preview_failures);
        }
        if !unavailable_options.is_empty() {
            body["unavailable_options"] = json!(unavailable_options);
        }
        if none_fit {
            body["none_fit"] = Value::Bool(true);
        }
        if let Some(comment) = comment.map(|text| text.trim().to_string()).filter(|text| !text.is_empty()) {
            body["comment"] = Value::String(comment);
        }
        let response = self
            .http
            .post(format!(
                "{}/v1/image-to-cad/jobs/{job_id}/feedback",
                self.endpoints.base_url
            ))
            .header("Authorization", format!("Bearer {}", api_key.expose()))
            .json(&body)
            .send()
            .await
            .map_err(network)?;
        let status = response.status();
        let body = response.bytes().await.map_err(network)?;
        if !status.is_success() {
            return Err(self.response_error(status.as_u16(), &body).await);
        }
        serde_json::from_slice(&body).map_err(|error| {
            Error::domain(
                "NETWORK_ERROR",
                format!("Invalid feedback response: {error}"),
            )
        })
    }

    /// Upload an image, poll until the job finishes, return the generated assets.
    pub async fn generate_from_image(
        &self,
        image: Vec<u8>,
        mime_type: String,
        prompt: Option<String>,
        filename: Option<String>,
    ) -> Result<Value> {
        let (_tx, rx) = tokio::sync::watch::channel(false);
        self.generate_from_image_cancellable(image, mime_type, prompt, filename, rx)
            .await?
            .ok_or_else(|| Error::domain("CANCELLED", "Generation cancelled"))
    }

    /// Upload an image, poll until the job finishes or `cancel` becomes true.
    /// Returns `Ok(None)` when cancelled (and asks the backend to cancel the job).
    pub async fn generate_from_image_cancellable(
        &self,
        image: Vec<u8>,
        mime_type: String,
        prompt: Option<String>,
        filename: Option<String>,
        mut cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<Value>> {
        if *cancel.borrow() {
            return Ok(None);
        }
        if image.is_empty() {
            return Err(Error::domain("INVALID_PARAMETER", "Image is empty"));
        }
        if image.len() > 15 << 20 {
            return Err(Error::domain(
                "INVALID_PARAMETER",
                "Image exceeds the 15 MiB upload limit",
            ));
        }
        let api_key = self.api_key().await?;
        let base_url = self.endpoints.base_url.clone();
        let mime = if mime_type.trim().is_empty() {
            "image/png".into()
        } else {
            mime_type
        };
        let name = filename.unwrap_or_else(|| "image.png".into());
        let part = Part::bytes(image)
            .file_name(name)
            .mime_str(&mime)
            .map_err(|error| Error::domain("INVALID_PARAMETER", error.to_string()))?;
        let mut form = Form::new().part("image", part);
        if let Some(prompt) = prompt
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
        {
            form = form.text("prompt", prompt);
        }
        let upload_fut = self
            .http
            .post(format!("{base_url}/v1/image-to-cad/jobs"))
            .header("Authorization", format!("Bearer {}", api_key.expose()))
            .multipart(form)
            .send();
        let response = tokio::select! {
            biased;
            _ = wait_cancel(&mut cancel) => return Ok(None),
            res = upload_fut => res.map_err(network)?,
        };
        let status = response.status();
        let body = response.bytes().await.map_err(network)?;
        if !status.is_success() {
            return Err(self.response_error(status.as_u16(), &body).await);
        }
        let created: Value = serde_json::from_slice(&body).map_err(|error| {
            Error::domain(
                "NETWORK_ERROR",
                format!("Invalid generate response: {error}"),
            )
        })?;
        let job_id = created
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::domain("NETWORK_ERROR", "Generate response missing job id"))?
            .to_string();

        let poll = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|error| Error::domain("NETWORK_ERROR", error.to_string()))?;
        // Ensemble cold starts can queue for many minutes; the backend worker
        // timeout is typically 900s, so keep listening past that.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20 * 60);
        loop {
            if *cancel.borrow() {
                self.cancel_image_job(&base_url, api_key.expose(), &job_id)
                    .await;
                return Ok(None);
            }
            if tokio::time::Instant::now() > deadline {
                return Err(Error::domain(
                    "TIMEOUT",
                    "Timed out waiting for image→CAD generation",
                ));
            }
            let poll_fut = poll
                .get(format!("{base_url}/v1/image-to-cad/jobs/{job_id}"))
                .header("Authorization", format!("Bearer {}", api_key.expose()))
                .send();
            let response = tokio::select! {
                biased;
                _ = wait_cancel(&mut cancel) => {
                    self.cancel_image_job(&base_url, api_key.expose(), &job_id).await;
                    return Ok(None);
                }
                res = poll_fut => res.map_err(network)?,
            };
            let status = response.status();
            let body = response.bytes().await.map_err(network)?;
            if !status.is_success() {
                return Err(self.response_error(status.as_u16(), &body).await);
            }
            let job: JobResponse = serde_json::from_slice(&body).map_err(|error| {
                Error::domain("NETWORK_ERROR", format!("Invalid job response: {error}"))
            })?;
            match job.status.as_str() {
                "succeeded" => return job.generation_value().map(Some),
                "cancelled" => {
                    return Ok(None);
                }
                "failed" => {
                    return Err(Error::domain(
                        "GENERATION_FAILED",
                        job.error.clone().unwrap_or_else(|| "Generation failed".into()),
                    ));
                }
                "queued" | "running" => {
                    tokio::select! {
                        biased;
                        _ = wait_cancel(&mut cancel) => {
                            self.cancel_image_job(&base_url, api_key.expose(), &job_id).await;
                            return Ok(None);
                        }
                        _ = tokio::time::sleep(Duration::from_millis(400)) => {}
                    }
                }
                other => {
                    return Err(Error::domain(
                        "NETWORK_ERROR",
                        format!("Unexpected job status: {other}"),
                    ));
                }
            }
        }
    }

    async fn cancel_image_job(&self, base_url: &str, api_key: &str, job_id: &str) {
        let _ = self
            .http
            .post(format!("{base_url}/v1/image-to-cad/jobs/{job_id}/cancel"))
            .header("Authorization", format!("Bearer {api_key}"))
            .timeout(Duration::from_secs(5))
            .send()
            .await;
    }

    async fn api_key(&self) -> Result<Secret> {
        let credentials = self.credentials.clone();
        tokio::task::spawn_blocking(move || credentials.get())
            .await
            .map_err(|_| {
                Error::domain(
                    "CREDENTIAL_UNAVAILABLE",
                    "Could not access the system keychain",
                )
            })?
            .and_then(|key| {
                key.ok_or_else(|| {
                    Error::domain("LLM_NOT_CONFIGURED", "Sign in to Cadpad Cloud in Settings")
                })
            })
    }

    /// A rejected bearer key cannot be recovered by retrying. Remove the stale
    /// credential so the app returns to its signed-out state and can mint a
    /// fresh key through browser sign-in.
    async fn response_error(&self, status: u16, body: &[u8]) -> Error {
        if status == 401
            && serde_json::from_slice::<Value>(body).is_ok_and(|value| {
                value.pointer("/error/code").and_then(Value::as_str) == Some("unauthorized")
            })
        {
            let credentials = self.credentials.clone();
            let _ = tokio::task::spawn_blocking(move || credentials.delete()).await;
            return Error::domain("LLM_NOT_CONFIGURED", SESSION_EXPIRED_MESSAGE);
        }
        api_error(status, body)
    }
}

fn default_device_dir() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .map(|home| home.join("Library/Application Support/cadpad/cloud"))
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .map(std::path::PathBuf::from)
            .map(|root| root.join("cadpad/cloud"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".config")))
            .map(|root| root.join("cadpad/cloud"))
    }
}

fn load_or_create_device_id(dir: Option<&std::path::Path>) -> String {
    let Some(dir) = dir else {
        return uuid::Uuid::new_v4().to_string();
    };
    let path = dir.join("device_id");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if uuid::Uuid::parse_str(trimmed).is_ok() {
            return trimmed.to_string();
        }
    }
    let generated = uuid::Uuid::new_v4().to_string();
    if std::fs::create_dir_all(dir).is_ok() {
        let _ = std::fs::write(&path, &generated);
    }
    generated
}

fn device_name() -> String {
    let from_env = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let raw = from_env
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| std::env::consts::OS.to_string());
    raw.chars()
        .filter(|ch| !ch.is_control())
        .take(128)
        .collect()
}

fn open_browser(url: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|error| {
                Error::domain("IO_ERROR", format!("Could not open the browser: {error}"))
            })?;
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map_err(|error| {
                Error::domain("IO_ERROR", format!("Could not open the browser: {error}"))
            })?;
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
            .map_err(|error| {
                Error::domain("IO_ERROR", format!("Could not open the browser: {error}"))
            })?;
        return Ok(());
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = url;
        Err(Error::domain(
            "UNSUPPORTED_OPERATION",
            "Browser sign-in is not supported on this platform",
        ))
    }
}

fn network(error: reqwest::Error) -> Error {
    Error::domain("NETWORK_ERROR", error.to_string())
}

fn api_error(status: u16, body: &[u8]) -> Error {
    if let Ok(value) = serde_json::from_slice::<Value>(body)
        && let Some(message) = value
            .pointer("/error/message")
            .and_then(Value::as_str)
            .filter(|message| !message.is_empty())
    {
        return Error::domain("API_ERROR", format!("HTTP {status}: {message}"));
    }
    let preview = String::from_utf8_lossy(body);
    let preview = preview.chars().take(240).collect::<String>();
    Error::domain("API_ERROR", format!("HTTP {status}: {preview}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    struct TestCredentials(String);
    impl Credentials for TestCredentials {
        fn get(&self) -> Result<Option<Secret>> {
            Ok(Some(Secret::new(self.0.clone())?))
        }
        fn set(&self, _: Secret) -> Result<()> {
            Ok(())
        }
        fn delete(&self) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn rate_chat_response_posts_feedback() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
                request.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).await.unwrap();
            let response = br#"{"conversation_id":"conv-1","turn_id":"turn-1","rating":-1}"#;
            reader
                .get_mut()
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        response.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            reader.get_mut().write_all(response).await.unwrap();
            (request, String::from_utf8(body).unwrap())
        });
        let cloud = CloudService {
            endpoints: Endpoints {
                base_url: format!("http://{address}"),
                auth_frontend_url: String::new(),
            },
            credentials: Arc::new(TestCredentials("cpd_test".into())),
            http: reqwest::Client::new(),
            device_id: "00000000-0000-4000-8000-000000000001".into(),
        };
        let result = cloud
            .rate_chat_response("conv-1", "turn-1", -1)
            .await
            .unwrap();
        assert_eq!(result["rating"], -1);
        let (request, body) = server.await.unwrap();
        assert!(request.starts_with("POST /v1/chat/feedback "));
        assert!(
            request
                .to_lowercase()
                .contains("authorization: bearer cpd_test")
        );
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["conversation_id"], "conv-1");
        assert_eq!(body["turn_id"], "turn-1");
        assert_eq!(body["rating"], -1);
    }

    #[tokio::test]
    async fn rate_image_job_posts_ranking() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
                request.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).await.unwrap();
            let response = br#"{"ok":true}"#;
            reader
                .get_mut()
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        response.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            reader.get_mut().write_all(response).await.unwrap();
            (request, String::from_utf8(body).unwrap())
        });
        let cloud = CloudService {
            endpoints: Endpoints {
                base_url: format!("http://{address}"),
                auth_frontend_url: String::new(),
            },
            credentials: Arc::new(TestCredentials("cpd_test".into())),
            http: reqwest::Client::new(),
            device_id: "00000000-0000-4000-8000-000000000001".into(),
        };
        cloud
            .rate_image_job(
                "job-1",
                vec!["opt_1".into()],
                vec!["opt_0".into(), "opt_1".into(), "opt_2".into()],
                Some("closest match".into()),
                false,
            )
            .await
            .unwrap();
        let (request, body) = server.await.unwrap();
        assert!(request.starts_with("POST /v1/image-to-cad/jobs/job-1/feedback "));
        assert!(
            request
                .to_lowercase()
                .contains("authorization: bearer cpd_test")
        );
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["ranking"], json!(["opt_1"]));
        assert_eq!(body["presented_order"], json!(["opt_0", "opt_1", "opt_2"]));
        assert_eq!(body["comment"], "closest match");
        assert!(body.get("none_fit").is_none());
    }

    struct ExpiringCredentials {
        key: std::sync::Mutex<Option<String>>,
    }
    impl Credentials for ExpiringCredentials {
        fn get(&self) -> Result<Option<Secret>> {
            match self.key.lock().unwrap().clone() {
                Some(key) => Ok(Some(Secret::new(key)?)),
                None => Ok(None),
            }
        }
        fn set(&self, secret: Secret) -> Result<()> {
            *self.key.lock().unwrap() = Some(secret.expose().to_string());
            Ok(())
        }
        fn delete(&self) -> Result<()> {
            *self.key.lock().unwrap() = None;
            Ok(())
        }
    }

    async fn unauthorized_server() -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
                request.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).await.unwrap();
            let response = br#"{"error":{"code":"unauthorized","message":"Valid Bearer API key or Firebase ID token required"}}"#;
            reader
                .get_mut()
                .write_all(
                    format!(
                        "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        response.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            reader.get_mut().write_all(response).await.unwrap();
            request
        });
        (format!("http://{address}"), server)
    }

    #[tokio::test]
    async fn unauthorized_account_clears_the_stale_key() {
        let (base_url, server) = unauthorized_server().await;
        let credentials = Arc::new(ExpiringCredentials {
            key: std::sync::Mutex::new(Some("cpd_stale".into())),
        });
        let cloud = CloudService {
            endpoints: Endpoints {
                base_url,
                auth_frontend_url: String::new(),
            },
            credentials: credentials.clone(),
            http: reqwest::Client::new(),
            device_id: "00000000-0000-4000-8000-000000000001".into(),
        };
        let error = cloud.account().await.unwrap_err();
        assert_eq!(error.code(), "LLM_NOT_CONFIGURED");
        assert!(error.to_string().contains("session expired"));
        assert!(credentials.get().unwrap().is_none());
        let request = server.await.unwrap();
        assert!(request.starts_with("GET /v1/account "));
    }

    async fn read_http_request(reader: &mut BufReader<tokio::net::TcpStream>) -> String {
        let mut request = String::new();
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            request.push_str(&line);
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.unwrap();
        request
    }

    async fn respond_json(stream: &mut tokio::net::TcpStream, status: &str, body: &str) {
        stream
            .write_all(
                format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        stream.write_all(body.as_bytes()).await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_generation_asks_backend_to_cancel_job() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (polled_tx, polled_rx) = tokio::sync::oneshot::channel();
        let (cancel_seen_tx, cancel_seen_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let upload = read_http_request(&mut reader).await;
            respond_json(
                reader.get_mut(),
                "202 Accepted",
                r#"{"id":"job_1","status":"queued"}"#,
            )
            .await;
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let poll = read_http_request(&mut reader).await;
            respond_json(
                reader.get_mut(),
                "200 OK",
                r#"{"id":"job_1","status":"queued"}"#,
            )
            .await;
            let _ = polled_tx.send(());
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let cancel = read_http_request(&mut reader).await;
            respond_json(
                reader.get_mut(),
                "200 OK",
                r#"{"id":"job_1","status":"cancelled"}"#,
            )
            .await;
            let _ = cancel_seen_tx.send(cancel);
            (upload, poll)
        });
        let cloud = CloudService {
            endpoints: Endpoints {
                base_url: format!("http://{address}"),
                auth_frontend_url: String::new(),
            },
            credentials: Arc::new(TestCredentials("cpd_test".into())),
            http: reqwest::Client::new(),
            device_id: "00000000-0000-4000-8000-000000000001".into(),
        };
        let (sender, receive) = tokio::sync::watch::channel(false);
        let generation = tokio::spawn(async move {
            cloud
                .generate_from_image_cancellable(
                    vec![137, 80, 78, 71],
                    "image/png".into(),
                    None,
                    Some("part.png".into()),
                    receive,
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(2), polled_rx)
            .await
            .expect("job should be polled")
            .unwrap();
        sender.send(true).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), generation)
            .await
            .expect("generation should stop promptly")
            .unwrap()
            .unwrap();
        assert!(result.is_none(), "cancelled generation returns no result");
        let cancel = tokio::time::timeout(Duration::from_secs(2), cancel_seen_rx)
            .await
            .expect("backend cancel should be called")
            .unwrap();
        assert!(cancel.starts_with("POST /v1/image-to-cad/jobs/job_1/cancel "));
        assert!(
            cancel
                .to_lowercase()
                .contains("authorization: bearer cpd_test")
        );
        let (upload, poll) = server.await.unwrap();
        assert!(upload.starts_with("POST /v1/image-to-cad/jobs "));
        assert!(poll.starts_with("GET /v1/image-to-cad/jobs/job_1 "));
    }

    #[tokio::test]
    async fn unauthorized_generation_clears_the_stale_key() {
        let (base_url, server) = unauthorized_server().await;
        let credentials = Arc::new(ExpiringCredentials {
            key: std::sync::Mutex::new(Some("cpd_stale".into())),
        });
        let cloud = CloudService {
            endpoints: Endpoints {
                base_url,
                auth_frontend_url: String::new(),
            },
            credentials: credentials.clone(),
            http: reqwest::Client::new(),
            device_id: "00000000-0000-4000-8000-000000000001".into(),
        };
        let error = cloud
            .generate_from_image(
                vec![137, 80, 78, 71],
                "image/png".into(),
                Some("bracket".into()),
                Some("bracket.png".into()),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "LLM_NOT_CONFIGURED");
        assert!(error.to_string().contains("session expired"));
        assert!(credentials.get().unwrap().is_none());
        let request = server.await.unwrap();
        assert!(request.starts_with("POST /v1/image-to-cad/jobs "));
        assert!(
            request
                .to_lowercase()
                .contains("authorization: bearer cpd_stale")
        );
    }

    #[tokio::test]
    async fn history_lists_jobs_and_fetches_a_completed_job() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let history = read_http_request(&mut reader).await;
            respond_json(
                reader.get_mut(),
                "200 OK",
                r#"{"jobs":[{"id":"job_1","status":"succeeded","created_at":"2026-12-17T13:25:24Z","prompt":"bracket"}]}"#,
            )
            .await;
            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let fetch = read_http_request(&mut reader).await;
            respond_json(
                reader.get_mut(),
                "200 OK",
                r#"{"id":"job_1","status":"succeeded","result":{"format":"step","entry_point":"model.step","source":"","assets":[{"path":"model.step","content_type":"model/step","content_base64":"YWJj"}],"alternates":[]}}"#,
            )
            .await;
            (history, fetch)
        });
        let cloud = CloudService {
            endpoints: Endpoints {
                base_url: format!("http://{address}"),
                auth_frontend_url: String::new(),
            },
            credentials: Arc::new(TestCredentials("cpd_test".into())),
            http: reqwest::Client::new(),
            device_id: "00000000-0000-4000-8000-000000000001".into(),
        };
        let history = cloud.image_history().await.unwrap();
        assert_eq!(history[0]["id"], "job_1");
        assert_eq!(history[0]["prompt"], "bracket");
        let job = cloud.image_job("job_1").await.unwrap();
        assert_eq!(job["job_id"], "job_1");
        assert_eq!(job["format"], "step");
        assert_eq!(job["assets"][0]["path"], "model.step");
        let (history_request, fetch_request) = server.await.unwrap();
        assert!(history_request.starts_with("GET /v1/image-to-cad/jobs "));
        assert!(fetch_request.starts_with("GET /v1/image-to-cad/jobs/job_1 "));
        assert!(
            history_request
                .to_lowercase()
                .contains("authorization: bearer cpd_test")
        );
    }
}
