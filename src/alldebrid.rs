//! Minimal client for the AllDebrid HTTP API (https://docs.alldebrid.com/).

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;

const BASE_URL: &str = "https://api.alldebrid.com";

/// The AllDebrid calls the app makes. [`Client`] talks to the real API;
/// `crate::mock::alldebrid::MockAllDebrid` stands in for it when `MOCK=true`.
pub trait Api: Send + Sync {
    /// Fetches the account behind `api_key`. Doubles as an API key check.
    fn user(&self, api_key: &str) -> Result<User, Error>;

    /// Lists all magnets on the account, in whatever order AllDebrid returns them.
    fn magnets(&self, api_key: &str) -> Result<Vec<Magnet>, Error>;

    /// Fetches the file lists of several magnets in one request. Each magnet
    /// gets its own result, since AllDebrid can fail individual IDs.
    fn magnet_files(&self, api_key: &str, ids: &[u64]) -> Result<Vec<(u64, FilesResult)>, Error>;

    /// Turns an AllDebrid file link (`https://alldebrid.com/f/...`) into a
    /// direct download URL. Direct URLs expire, so unlock just before use.
    fn unlock_link(&self, api_key: &str, link: &str) -> Result<String, Error>;
}

pub struct Client {
    agent: ureq::Agent,
}

impl Client {
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .user_agent(concat!("debrid-watch/", env!("CARGO_PKG_VERSION")))
            .timeout_global(Some(Duration::from_secs(15)))
            // AllDebrid reports failures in the JSON body, sometimes with a
            // non-2xx status, so read the body regardless of the status code.
            .http_status_as_error(false)
            .build();
        Self {
            agent: config.into(),
        }
    }
}

impl Api for Client {
    fn user(&self, api_key: &str) -> Result<User, Error> {
        let response = self
            .agent
            .get(format!("{BASE_URL}/v4/user"))
            .header("Authorization", format!("Bearer {api_key}"))
            .call()?;
        let data: UserData = parse(response)?;
        Ok(data.user)
    }

    fn magnets(&self, api_key: &str) -> Result<Vec<Magnet>, Error> {
        let response = self
            .agent
            .post(format!("{BASE_URL}/v4.1/magnet/status"))
            .header("Authorization", format!("Bearer {api_key}"))
            .send_empty()?;
        let data: MagnetsData = parse(response)?;
        Ok(data.magnets.into_vec())
    }

    fn magnet_files(
        &self,
        api_key: &str,
        ids: &[u64],
    ) -> Result<Vec<(u64, FilesResult)>, Error> {
        let ids: Vec<String> = ids.iter().map(u64::to_string).collect();
        let form = ids.iter().map(|id| ("id[]", id.as_str()));
        let response = self
            .agent
            .post(format!("{BASE_URL}/v4/magnet/files"))
            .header("Authorization", format!("Bearer {api_key}"))
            .send_form(form)?;
        let data: FilesData = parse(response)?;
        Ok(data.magnets.into_iter().map(FilesEntry::into_result).collect())
    }

    /// If AllDebrid needs time to generate the link, this waits for it,
    /// checking every few seconds for up to about a minute.
    fn unlock_link(&self, api_key: &str, link: &str) -> Result<String, Error> {
        let response = self
            .agent
            .post(format!("{BASE_URL}/v4/link/unlock"))
            .header("Authorization", format!("Bearer {api_key}"))
            .send_form([("link", link)])?;
        let data: UnlockData = parse(response)?;
        match data.delayed {
            Some(id) => self.wait_for_delayed_link(api_key, id),
            None if !data.link.is_empty() => Ok(data.link),
            None => Err(api_error("NO_LINK", "AllDebrid returned no download link")),
        }
    }
}

impl Client {
    fn wait_for_delayed_link(&self, api_key: &str, id: u64) -> Result<String, Error> {
        // AllDebrid asks for at least 5 seconds between checks.
        const INTERVAL: Duration = Duration::from_secs(5);
        const ATTEMPTS: u32 = 12;

        log::info!("waiting for delayed link {id}");
        for _ in 0..ATTEMPTS {
            std::thread::sleep(INTERVAL);
            let id = id.to_string();
            let response = self
                .agent
                .post(format!("{BASE_URL}/v4/link/delayed"))
                .header("Authorization", format!("Bearer {api_key}"))
                .send_form([("id", id.as_str())])?;
            let data: DelayedData = parse(response)?;
            match data.status {
                2 if !data.link.is_empty() => return Ok(data.link),
                3 => return Err(api_error("DELAYED_FAILED", "AllDebrid could not generate the download link")),
                _ => {}
            }
        }
        Err(api_error("DELAYED_TIMEOUT", "AllDebrid took too long to generate the download link"))
    }
}

fn api_error(code: &str, message: &str) -> Error {
    Error::Api(ApiError {
        code: code.to_string(),
        message: message.to_string(),
    })
}

#[derive(Deserialize)]
struct UnlockData {
    #[serde(default)]
    link: String,
    /// Set when the link isn't ready yet; poll `link/delayed` with it.
    #[serde(default)]
    delayed: Option<u64>,
}

#[derive(Deserialize)]
struct DelayedData {
    /// 1: still processing, 2: ready, 3: failed.
    status: u32,
    #[serde(default)]
    link: String,
}

fn parse<T: DeserializeOwned>(mut response: ureq::http::Response<ureq::Body>) -> Result<T, Error> {
    let envelope: Envelope<T> = response.body_mut().read_json()?;
    match envelope {
        Envelope::Success { data } => Ok(data),
        Envelope::Error { error } => Err(Error::Api(error)),
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
enum Envelope<T> {
    Success { data: T },
    Error { error: ApiError },
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

#[derive(Debug)]
pub enum Error {
    Http(ureq::Error),
    Api(ApiError),
}

impl From<ureq::Error> for Error {
    fn from(e: ureq::Error) -> Self {
        Error::Http(e)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Http(e) => write!(f, "could not reach AllDebrid: {e}"),
            Error::Api(e) => write!(f, "{} ({})", e.message, e.code),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Deserialize)]
struct UserData {
    user: User,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub username: String,
    #[serde(default)]
    pub is_premium: bool,
}

#[derive(Deserialize)]
struct MagnetsData {
    magnets: MagnetList,
}

/// The docs show `magnets` as an array, but some AllDebrid responses return
/// an object keyed by magnet ID instead, so accept both.
#[derive(Deserialize)]
#[serde(untagged)]
enum MagnetList {
    List(Vec<Magnet>),
    Map(BTreeMap<String, Magnet>),
}

impl MagnetList {
    fn into_vec(self) -> Vec<Magnet> {
        match self {
            MagnetList::List(v) => v,
            MagnetList::Map(m) => m.into_values().collect(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Magnet {
    pub id: u64,
    pub filename: String,
    #[serde(default)]
    pub size: u64,
    pub status: String,
    pub status_code: u32,
    /// Unix timestamp of when the magnet was added to AllDebrid.
    #[serde(default)]
    pub upload_date: i64,
}

impl Magnet {
    pub fn is_ready(&self) -> bool {
        self.status_code == 4
    }

    pub fn is_error(&self) -> bool {
        self.status_code >= 5
    }
}

/// One magnet's file list from `magnet/files`, or why AllDebrid couldn't give it.
pub type FilesResult = Result<Vec<MagnetFile>, ApiError>;

/// One file inside a magnet, with its folder path flattened.
#[derive(Debug, Clone)]
pub struct MagnetFile {
    /// Path inside the torrent, `/`-separated, e.g. `Movie/Subs/English.srt`.
    pub path: String,
    pub size: u64,
    /// AllDebrid link for the file. It must be unlocked before it can be downloaded.
    pub link: String,
}

#[derive(Deserialize)]
struct FilesData {
    magnets: Vec<FilesEntry>,
}

#[derive(Deserialize)]
struct FilesEntry {
    #[serde(deserialize_with = "id_from_string_or_number")]
    id: u64,
    #[serde(default)]
    files: Option<Vec<FileNode>>,
    #[serde(default)]
    error: Option<ApiError>,
}

impl FilesEntry {
    fn into_result(self) -> (u64, Result<Vec<MagnetFile>, ApiError>) {
        let result = match (self.files, self.error) {
            (_, Some(error)) => Err(error),
            (Some(nodes), None) => {
                let mut files = Vec::new();
                flatten(&nodes, "", &mut files);
                Ok(files)
            }
            (None, None) => Err(ApiError {
                code: "NO_FILES".to_string(),
                message: "AllDebrid returned no file list".to_string(),
            }),
        };
        (self.id, result)
    }
}

/// A node in AllDebrid's file tree: a folder has `e` (entries), a file has
/// `s` (size) and `l` (link).
#[derive(Deserialize)]
struct FileNode {
    n: String,
    #[serde(default)]
    s: u64,
    #[serde(default)]
    l: Option<String>,
    #[serde(default)]
    e: Option<Vec<FileNode>>,
}

fn flatten(nodes: &[FileNode], parent: &str, out: &mut Vec<MagnetFile>) {
    for node in nodes {
        let path = if parent.is_empty() {
            node.n.clone()
        } else {
            format!("{parent}/{}", node.n)
        };
        match &node.e {
            Some(children) => flatten(children, &path, out),
            None => out.push(MagnetFile {
                path,
                size: node.s,
                link: node.l.clone().unwrap_or_default(),
            }),
        }
    }
}

/// `magnet/files` returns IDs as strings while `magnet/status` uses numbers.
fn id_from_string_or_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        Number(u64),
        String(String),
    }
    match Id::deserialize(d)? {
        Id::Number(n) => Ok(n),
        Id::String(s) => s.parse().map_err(serde::de::Error::custom),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_magnet_list() {
        let body = r#"{
            "status": "success",
            "data": {
                "magnets": [{
                    "id": 123456,
                    "filename": "ubuntu-16.04.2-live-server-amd64.iso",
                    "size": 587400285,
                    "status": "Downloading",
                    "statusCode": 1,
                    "downloaded": 255400192,
                    "uploaded": 0,
                    "seeders": 7,
                    "downloadSpeed": 18874368,
                    "uploadSpeed": 0,
                    "uploadDate": 1557133868,
                    "completionDate": 0
                }]
            }
        }"#;
        let env: Envelope<MagnetsData> = serde_json::from_str(body).unwrap();
        let Envelope::Success { data } = env else {
            panic!("expected success")
        };
        let magnets = data.magnets.into_vec();
        assert_eq!(magnets.len(), 1);
        assert_eq!(magnets[0].id, 123456);
        assert_eq!(magnets[0].status_code, 1);
        assert_eq!(magnets[0].upload_date, 1557133868);
    }

    #[test]
    fn parses_magnet_map() {
        let body = r#"{"status":"success","data":{"magnets":{
            "1": {"id":1,"filename":"a","size":1,"status":"Ready","statusCode":4,"uploadDate":10}
        }}}"#;
        let env: Envelope<MagnetsData> = serde_json::from_str(body).unwrap();
        let Envelope::Success { data } = env else {
            panic!("expected success")
        };
        assert_eq!(data.magnets.into_vec()[0].filename, "a");
    }

    /// Key for the live tests below, which call the real AllDebrid API.
    /// Run them with `ALLDEBRID_API_KEY=... cargo test -- --ignored`.
    fn live_api_key() -> String {
        std::env::var("ALLDEBRID_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())
            .expect("set ALLDEBRID_API_KEY to run live tests")
    }

    #[test]
    #[ignore = "calls the real AllDebrid API; needs ALLDEBRID_API_KEY"]
    fn live_user() {
        let user = Client::new().user(&live_api_key()).unwrap();
        assert!(!user.username.is_empty());
    }

    #[test]
    #[ignore = "calls the real AllDebrid API; needs ALLDEBRID_API_KEY"]
    fn live_magnets() {
        let magnets = Client::new().magnets(&live_api_key()).unwrap();
        println!("{} magnets on account", magnets.len());
    }

    #[test]
    #[ignore = "calls the real AllDebrid API"]
    fn live_bad_key_is_rejected() {
        match Client::new().user("not-a-real-key") {
            Err(Error::Api(e)) => assert_eq!(e.code, "AUTH_BAD_APIKEY"),
            other => panic!("expected AUTH_BAD_APIKEY, got {other:?}"),
        }
    }

    #[test]
    fn parses_magnet_files() {
        let body = r#"{"status":"success","data":{"magnets":[
            {"id":"854266520","files":[{"n":"Moana 2016","e":[
                {"n":"Moana 2016.mkv","s":2900037817,"l":"https://alldebrid.com/f/a"},
                {"n":"Subs","e":[{"n":"English.srt","s":84899,"l":"https://alldebrid.com/f/b"}]}
            ]}]},
            {"id":"2","files":[{"n":"single.mkv","s":10,"l":"https://alldebrid.com/f/c"}]},
            {"id":"3","error":{"code":"MAGNET_INVALID_ID","message":"This magnet ID does not exists or is invalid"}}
        ]}}"#;
        let env: Envelope<FilesData> = serde_json::from_str(body).unwrap();
        let Envelope::Success { data } = env else {
            panic!("expected success")
        };
        let results: Vec<_> = data.magnets.into_iter().map(FilesEntry::into_result).collect();

        let (id, files) = &results[0];
        assert_eq!(*id, 854266520);
        let files = files.as_ref().unwrap();
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["Moana 2016/Moana 2016.mkv", "Moana 2016/Subs/English.srt"]);
        assert_eq!(files[0].size, 2900037817);
        assert_eq!(files[1].link, "https://alldebrid.com/f/b");

        assert_eq!(results[1].1.as_ref().unwrap()[0].path, "single.mkv");
        assert_eq!(results[2].1.as_ref().unwrap_err().code, "MAGNET_INVALID_ID");
    }

    #[test]
    fn parses_unlock() {
        let body = r#"{"status":"success","data":{
            "link":"http:\/\/ombfyx.debrid.it\/dl\/abcdefgh12\/somefile.txt","host":"example",
            "filename":"somefile.txt","paws":false,"filesize":699400192,"streams":[],
            "id":"abcdefgh12","hostDomain":"example.com"}}"#;
        let env: Envelope<UnlockData> = serde_json::from_str(body).unwrap();
        let Envelope::Success { data } = env else {
            panic!("expected success")
        };
        assert_eq!(data.link, "http://ombfyx.debrid.it/dl/abcdefgh12/somefile.txt");
        assert_eq!(data.delayed, None);

        let body = r#"{"status":"success","data":{"link":"","delayed":42}}"#;
        let env: Envelope<UnlockData> = serde_json::from_str(body).unwrap();
        let Envelope::Success { data } = env else {
            panic!("expected success")
        };
        assert_eq!(data.delayed, Some(42));
    }

    #[test]
    fn parses_error() {
        let body = r#"{"status":"error","error":{"code":"AUTH_BAD_APIKEY","message":"The auth apikey is invalid"}}"#;
        let env: Envelope<UserData> = serde_json::from_str(body).unwrap();
        let Envelope::Error { error } = env else {
            panic!("expected error")
        };
        assert_eq!(error.code, "AUTH_BAD_APIKEY");
    }
}
