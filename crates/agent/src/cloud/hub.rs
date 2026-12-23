//! Publishes models to Cadpad Hub: a cloud project per model, its files as
//! content-addressed blobs, one revision per publish, then the public listing.
use super::{CloudService, api_error, network};
use crate::credentials::Secret;
use cadpad_core::{
    Error, Result,
    hub::PublishableModel,
    mesh_thumbnail::{MAX_POSED_SIZE, PosedStl, render_posed_stl_thumbnail},
};
use reqwest::{Method, RequestBuilder, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path, time::Duration};

/// Model files can be several MiB, so they get longer than API calls.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// Text shown on the listing.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Listing {
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub license: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Published {
    pub url: String,
    /// False when the display mesh was over the upload limit. Visitors then
    /// see the picture until they sign in.
    pub public_view: bool,
}

/// Model key → its listing, so publishing again updates it.
type Listings = BTreeMap<String, Saved>;

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    project: String,
    /// The text last published. None until a publish has succeeded.
    listing: Option<Listing>,
}

fn read_listings(path: &Path) -> Listings {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_listing(path: &Path, model: String, saved: Saved) -> Result<()> {
    let mut known = read_listings(path);
    known.insert(model, saved);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(std::fs::write(path, serde_json::to_vec_pretty(&known)?)?)
}

struct File {
    sha256: String,
    content_type: &'static str,
    bytes: Vec<u8>,
}

impl File {
    fn new(content_type: &'static str, bytes: Vec<u8>) -> Self {
        let sha256 = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Self {
            sha256,
            content_type,
            bytes,
        }
    }
}

#[derive(Deserialize)]
struct Project {
    id: String,
    #[serde(default)]
    head_revision_id: String,
}

#[derive(Deserialize)]
struct Found {
    project: Project,
}

#[derive(Deserialize)]
struct Upload {
    missing: Vec<String>,
    #[serde(default)]
    too_large: Vec<String>,
    #[serde(default)]
    upload_urls: BTreeMap<String, String>,
}

impl CloudService {
    /// What this computer last published for a model, and where.
    pub fn published_listing(&self, listings: &Path, model: &str) -> Option<(Listing, String)> {
        let saved = read_listings(listings).remove(&self.listing_key(model))?;
        Some((saved.listing?, self.listing_url(&saved.project)))
    }

    /// Open a listing in the browser. Only Hub pages are opened.
    pub fn open_listing(&self, url: &str) -> Result<()> {
        if !url.starts_with(&self.listing_url("")) {
            return Err(Error::domain("INVALID_REQUEST", "This is not a Hub page"));
        }
        super::open_browser(url)
    }

    fn listing_url(&self, project: &str) -> String {
        format!("{}/hub/{project}", self.endpoints.auth_frontend_url)
    }

    /// Local, staging and hosted APIs have separate projects.
    fn listing_key(&self, model: &str) -> String {
        format!("{}\n{model}", self.endpoints.base_url)
    }

    /// Publish `model`, with `mesh` (binary STL) as its public 3D view.
    /// `listings` is the file that remembers which listing each model has.
    pub async fn publish_model(
        &self,
        listings: &Path,
        model: PublishableModel,
        mesh: Vec<u8>,
        listing: Listing,
        progress: impl Fn(&'static str),
    ) -> Result<Published> {
        let key = self.api_key().await?;
        progress("Preparing the preview…");
        let (mesh, preview) = tokio::task::spawn_blocking(move || {
            let preview = preview_png(&mesh);
            (File::new("model/stl", mesh), preview)
        })
        .await
        .map_err(|_| Error::domain("IO_ERROR", "Could not prepare the preview"))?;
        let preview = File::new("image/png", preview?);
        let source = File::new(
            if model.bytes.starts_with(b"PK") {
                "application/zip"
            } else {
                "application/json"
            },
            model.bytes,
        );

        progress("Uploading…");
        let project = self.listing_project(&key, listings, &model.key, &listing.title).await?;
        let path = format!("/v1/projects/{}", project.id);
        let files = [&source, &mesh, &preview];
        let candidates: Vec<Value> = files
            .iter()
            .map(|file| json!({"sha256": file.sha256, "size_bytes": file.bytes.len(), "content_type": file.content_type}))
            .collect();
        let upload: Upload = self
            .hub_json(&key, Method::POST, &format!("{path}/blobs/missing"), &json!({"blobs": candidates}))
            .await?;
        if upload.too_large.contains(&source.sha256) {
            return Err(Error::domain(
                "INVALID_REQUEST",
                "This model is over the Hub file size limit. Remove large imported files and try again",
            ));
        }
        for file in files {
            if upload.missing.contains(&file.sha256) {
                self.upload(&key, &path, file, upload.upload_urls.get(&file.sha256)).await?;
            }
        }
        let public_view = !upload.too_large.contains(&mesh.sha256);

        progress("Publishing…");
        let revision: Value = self
            .hub_json(
                &key,
                Method::POST,
                &format!("{path}/revisions"),
                &json!({
                    "parent_revision_id": project.head_revision_id,
                    "manifest": {"schema": "cadpad.hub/1", "entry": model.entry, "model_sha256": source.sha256},
                    "summary": "Published from Cadpad",
                }),
            )
            .await?;
        let _: Value = self
            .hub_json(
                &key,
                Method::POST,
                &format!("{path}/publication"),
                &json!({
                    "revision_id": revision["id"],
                    "title": listing.title,
                    "description": listing.description,
                    "license": listing.license,
                    "cadpad_sha256": source.sha256,
                    "preview_sha256": preview.sha256,
                    "view_sha256": if public_view { mesh.sha256.as_str() } else { "" },
                }),
            )
            .await?;
        save_listing(
            listings,
            self.listing_key(&model.key),
            Saved {
                project: project.id.clone(),
                listing: Some(listing),
            },
        )?;
        Ok(Published {
            url: self.listing_url(&project.id),
            public_view,
        })
    }

    /// The cloud project behind this model's listing. A new one is created the
    /// first time, or when the listing was deleted or belongs to another account.
    async fn listing_project(
        &self,
        key: &Secret,
        listings: &Path,
        model: &str,
        title: &str,
    ) -> Result<Project> {
        let model = self.listing_key(model);
        if let Some(Saved { project: id, .. }) = read_listings(listings).get(&model) {
            let response = self
                .hub_request(key, Method::GET, &format!("/v1/projects/{id}"))
                .send()
                .await
                .map_err(network)?;
            if response.status() != StatusCode::NOT_FOUND {
                let found: Found = self.decode(response).await?;
                return Ok(found.project);
            }
        }
        let project: Project = self
            .hub_json(key, Method::POST, "/v1/projects", &json!({"name": title}))
            .await?;
        // Saved before uploading, so a failed publish does not leave a second project.
        save_listing(
            listings,
            model,
            Saved {
                project: project.id.clone(),
                listing: None,
            },
        )?;
        Ok(project)
    }

    async fn upload(&self, key: &Secret, project: &str, file: &File, url: Option<&String>) -> Result<()> {
        let blob = format!("{project}/blobs/{}", file.sha256);
        let Some(url) = url else {
            let response = self
                .hub_request(key, Method::PUT, &blob)
                .timeout(UPLOAD_TIMEOUT)
                .header("Content-Type", file.content_type)
                .body(file.bytes.clone())
                .send()
                .await
                .map_err(network)?;
            return self.decode::<Value>(response).await.map(|_| ());
        };
        // The storage URL is already signed; the account key must not be sent there.
        let response = self
            .http
            .put(url)
            .timeout(UPLOAD_TIMEOUT)
            .body(file.bytes.clone())
            .send()
            .await
            .map_err(|error| network(error.without_url()))?;
        if !response.status().is_success() {
            return Err(api_error(response.status().as_u16(), b"Could not upload the model"));
        }
        self.hub_json::<Value>(
            key,
            Method::POST,
            &format!("{blob}/confirm"),
            &json!({"content_type": file.content_type}),
        )
        .await
        .map(|_| ())
    }

    fn hub_request(&self, key: &Secret, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.endpoints.base_url))
            .header("Authorization", format!("Bearer {}", key.expose()))
    }

    async fn hub_json<T: serde::de::DeserializeOwned>(
        &self,
        key: &Secret,
        method: Method,
        path: &str,
        body: &Value,
    ) -> Result<T> {
        let response = self
            .hub_request(key, method, path)
            .json(body)
            .send()
            .await
            .map_err(network)?;
        self.decode(response).await
    }

    async fn decode<T: serde::de::DeserializeOwned>(&self, response: reqwest::Response) -> Result<T> {
        let status = response.status();
        let body = response.bytes().await.map_err(network)?;
        if !status.is_success() {
            return Err(self.response_error(status.as_u16(), &body).await);
        }
        serde_json::from_slice(&body)
            .map_err(|error| Error::domain("NETWORK_ERROR", format!("Invalid Hub response: {error}")))
    }
}

/// The app's shaded thumbnail as a transparent PNG for Hub cards.
fn preview_png(stl: &[u8]) -> Result<Vec<u8>> {
    let part = PosedStl {
        bytes: stl,
        rotation: [0.0, 0.0, 0.0, 1.0],
        translation: [0.0; 3],
        highlighted: false,
    };
    let thumbnail = render_posed_stl_thumbnail(&[part], MAX_POSED_SIZE)?;
    let mut pixels = Vec::with_capacity(thumbnail.pixels.len() / 3 * 4);
    for pixel in thumbnail.pixels.chunks_exact(3) {
        let light = 0.6 + 0.8 * f32::from(pixel[0]) / 255.0;
        pixels.extend([126.0, 144.0, 166.0].map(|tint: f32| (tint * light).min(255.0) as u8));
        pixels.push(pixel[1]);
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(
        &mut png,
        &pixels,
        thumbnail.size,
        thumbnail.size,
        image::ExtendedColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|error| Error::domain("IO_ERROR", format!("Could not write the preview: {error}")))?;
    Ok(png.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::Endpoints;
    use std::sync::Arc;

    struct Key(String);
    impl crate::credentials::Credentials for Key {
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

    /// Opens, builds and publishes a model like the app does, twice, against a
    /// local cadpad-backend:
    /// `CADPAD_API_URL=http://127.0.0.1:8080 CADPAD_HUB_TEST_KEY=cpd_… CADPAD_HUB_TEST_MODEL=/path/model.cadpad
    /// CADPAD_NATIVE_WORKER=/path/cadpad-candidate-worker cargo test -p cadpad-agent publishes_to_a_local -- --ignored`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs a running cadpad-backend"]
    async fn publishes_to_a_local_backend_and_updates_the_listing() {
        let var = |name: &str| std::env::var(name).unwrap();
        let cloud = CloudService {
            endpoints: Endpoints::resolve(),
            credentials: Arc::new(Key(var("CADPAD_HUB_TEST_KEY"))),
            http: reqwest::Client::new(),
            device_id: String::new(),
        };
        let folder = tempfile::tempdir().unwrap();
        let listings = folder.path().join("cloud/hub.json");
        let worker = cadpad_core::worker::WorkerConfig::native()
            .expect("the native worker")
            .uncontained_for_trusted_tests();
        let core = cadpad_core::Core::open(folder.path().join("app"), worker).await.unwrap();
        let entry = std::path::PathBuf::from(var("CADPAD_HUB_TEST_MODEL"));
        let opened = core.open_native(&entry, "test").await.unwrap();
        let workspace = opened.workspace_id;
        let job = core
            .build(&workspace, &opened.base_revision, &opened.draft.id, "test")
            .await
            .unwrap();
        let job = core
            .wait_job(&workspace, &job.id, Duration::from_secs(120), "test")
            .await
            .unwrap();
        let revision = job.resulting_revision.as_deref().expect("the model builds");
        let mut urls = Vec::new();
        for title in ["First title", "Published from the app"] {
            let model = core.publishable_model(&workspace, revision).await.unwrap();
            let key = model.key.clone();
            let exported = core
                .query(&workspace, revision, "export", json!({"format": "STL", "pose_version": 0}))
                .await
                .unwrap();
            let handle = exported["handle"].as_str().unwrap();
            let mut mesh = core.freeze_export(&workspace, revision, handle).await.unwrap();
            let listing = Listing {
                title: title.into(),
                description: "Built and published by the app's own code.".into(),
                license: "CC BY 4.0".into(),
            };
            let published = cloud
                .publish_model(&listings, model, mesh.read_bytes().unwrap(), listing.clone(), |_| {})
                .await
                .unwrap();
            assert!(published.public_view);
            assert_eq!(
                cloud.published_listing(&listings, &key),
                Some((listing, published.url.clone()))
            );
            urls.push(published.url);
        }
        assert_eq!(urls[0], urls[1], "publishing again must update the listing");
        println!("{}", urls[1]);
    }
}
