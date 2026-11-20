//! A fake AllDebrid account with a fixed set of magnets.
//!
//! The magnets cover the cases the UI handles: TV season packs and single
//! episodes, movies with subtitles and samples, "other" files, a magnet still
//! downloading on AllDebrid, a failed magnet, one whose file list can't be
//! fetched, one whose links can't be unlocked, and one whose downloads fail in
//! aria2 (see [`super::aria2`]). There are more than ten, so the Home page has
//! two pages. Two magnets turn up after startup, so the Latest tab fills in:
//! one at startup that finishes downloading a minute later, and one two
//! minutes after startup.

use crate::alldebrid::{Api, ApiError, Error, FilesResult, Magnet, MagnetFile, User};
use crate::unix_now;

use super::{INVALID_CREDENTIAL, masked, stable_hash};

/// Added to an unlocked URL to make the mock aria2 fail that download.
pub const FAIL_MARKER: &str = "mock-fail";

const LINK_PREFIX: &str = "https://alldebrid.com/f/mock-";
const DAY: i64 = 86_400;
const MB: u64 = 1_000_000;
const GB: u64 = 1_000 * MB;

pub struct MockAllDebrid {
    /// Unix time the mock was created; magnet times are relative to it.
    started: i64,
}

impl MockAllDebrid {
    pub fn new() -> Self {
        Self::starting_at(unix_now())
    }

    fn starting_at(started: i64) -> Self {
        Self { started }
    }

    /// Seconds since the mock was created.
    fn elapsed(&self) -> i64 {
        unix_now() - self.started
    }

    /// The magnets on the account right now.
    fn visible(&self) -> impl Iterator<Item = &'static Fixture> {
        let elapsed = self.elapsed();
        FIXTURES.iter().filter(move |f| f.added <= elapsed)
    }

    fn magnet(&self, f: &Fixture) -> Magnet {
        let (status, status_code) = match f.behaviour {
            Behaviour::ReadyAfter(t) if self.elapsed() < t => ("Downloading", 1),
            Behaviour::Failed => ("Upload fail", 5),
            _ => ("Ready", 4),
        };
        Magnet {
            id: f.id,
            filename: f.name.to_string(),
            size: f.files.iter().map(|(_, size)| size).sum(),
            status: status.to_string(),
            status_code,
            upload_date: self.started + f.added,
        }
    }

    fn files(&self, id: u64) -> FilesResult {
        let Some(f) = self.visible().find(|f| f.id == id) else {
            return Err(api_error("MAGNET_INVALID_ID", "This magnet ID does not exists or is invalid"));
        };
        if !self.magnet(f).is_ready() {
            return Err(api_error("MAGNET_NOT_READY", "Mock: this magnet is not ready yet"));
        }
        if matches!(f.behaviour, Behaviour::FilesError) {
            return Err(api_error("MOCK_FILES_ERROR", "Mock: could not list this magnet's files"));
        }
        Ok(f
            .files
            .iter()
            .enumerate()
            .map(|(i, (path, size))| MagnetFile {
                path: path.to_string(),
                size: *size,
                link: format!("{LINK_PREFIX}{}-{i}", f.id),
            })
            .collect())
    }

    fn unlock(&self, link: &str) -> Result<String, Error> {
        let not_found = || Err(Error::Api(api_error("LINK_DOWN", "Mock: this link is unavailable")));
        let Some((id, index)) = link
            .strip_prefix(LINK_PREFIX)
            .and_then(|rest| rest.split_once('-'))
            .and_then(|(id, i)| Some((id.parse::<u64>().ok()?, i.parse::<usize>().ok()?)))
        else {
            return not_found();
        };
        let Some(f) = self.visible().find(|f| f.id == id) else {
            return not_found();
        };
        let Some((path, _)) = f.files.get(index) else {
            return not_found();
        };
        if matches!(f.behaviour, Behaviour::UnlockFails) {
            return Err(Error::Api(api_error("LINK_HOST_UNAVAILABLE", "Mock: host is under maintenance")));
        }
        let name = path.rsplit('/').next().unwrap_or(path).replace(' ', "%20");
        let token = stable_hash(link) & 0xff_ffff_ffff;
        let mut url = format!("https://mock-debrid.invalid/dl/{token:010x}/{name}");
        if matches!(f.behaviour, Behaviour::DownloadFails) {
            url.push('?');
            url.push_str(FAIL_MARKER);
        }
        Ok(url)
    }
}

impl Api for MockAllDebrid {
    fn user(&self, api_key: &str) -> Result<User, Error> {
        let result = check_key(api_key).map(|()| User {
            username: "mock-user".to_string(),
            is_premium: true,
        });
        match &result {
            Ok(u) => log::info!("alldebrid.user(api_key={}) -> user {}", masked(api_key), u.username),
            Err(e) => log::info!("alldebrid.user(api_key={}) -> error: {e}", masked(api_key)),
        }
        result
    }

    fn magnets(&self, api_key: &str) -> Result<Vec<Magnet>, Error> {
        let result = check_key(api_key).map(|()| self.visible().map(|f| self.magnet(f)).collect::<Vec<_>>());
        match &result {
            Ok(magnets) => {
                let list: Vec<String> = magnets
                    .iter()
                    .map(|m| format!("{} {}", m.id, m.status))
                    .collect();
                log::info!(
                    "alldebrid.magnets(api_key={}) -> {} magnet(s): {}",
                    masked(api_key),
                    magnets.len(),
                    list.join(", ")
                );
            }
            Err(e) => log::info!("alldebrid.magnets(api_key={}) -> error: {e}", masked(api_key)),
        }
        result
    }

    fn magnet_files(&self, api_key: &str, ids: &[u64]) -> Result<Vec<(u64, FilesResult)>, Error> {
        let result = check_key(api_key).map(|()| ids.iter().map(|&id| (id, self.files(id))).collect::<Vec<_>>());
        match &result {
            Ok(results) => {
                let summary: Vec<String> = results
                    .iter()
                    .map(|(id, r)| match r {
                        Ok(files) => format!("{id}: {} file(s)", files.len()),
                        Err(e) => format!("{id}: error {}", e.code),
                    })
                    .collect();
                log::info!(
                    "alldebrid.magnet_files(api_key={}, ids={ids:?}) -> {}",
                    masked(api_key),
                    summary.join(", ")
                );
            }
            Err(e) => log::info!(
                "alldebrid.magnet_files(api_key={}, ids={ids:?}) -> error: {e}",
                masked(api_key)
            ),
        }
        result
    }

    fn unlock_link(&self, api_key: &str, link: &str) -> Result<String, Error> {
        let result = check_key(api_key).and_then(|()| self.unlock(link));
        match &result {
            Ok(url) => log::info!("alldebrid.unlock_link(api_key={}, link={link}) -> {url}", masked(api_key)),
            Err(e) => log::info!("alldebrid.unlock_link(api_key={}, link={link}) -> error: {e}", masked(api_key)),
        }
        result
    }
}

fn check_key(api_key: &str) -> Result<(), Error> {
    if api_key == INVALID_CREDENTIAL {
        return Err(Error::Api(api_error("AUTH_BAD_APIKEY", "The auth apikey is invalid")));
    }
    Ok(())
}

fn api_error(code: &str, message: &str) -> ApiError {
    ApiError {
        code: code.to_string(),
        message: message.to_string(),
    }
}

enum Behaviour {
    Ready,
    /// Downloading on AllDebrid until this many seconds after startup.
    ReadyAfter(i64),
    /// AllDebrid failed it (status code 5).
    Failed,
    /// Ready, but `magnet/files` returns an error for it.
    FilesError,
    /// Ready, but its links can't be unlocked.
    UnlockFails,
    /// Ready, but the mock aria2 fails its downloads partway through.
    DownloadFails,
}

struct Fixture {
    id: u64,
    name: &'static str,
    /// When it was added, in seconds relative to startup. A positive value
    /// means it shows up on the account that long after startup.
    added: i64,
    behaviour: Behaviour,
    /// Paths inside the magnet, with sizes in bytes.
    files: &'static [(&'static str, u64)],
}

const FIXTURES: &[Fixture] = &[
    Fixture {
        id: 1001,
        name: "Severance.S02.1080p.ATVP.WEB-DL.DDP5.1.H.264-NTb",
        added: -3 * DAY,
        behaviour: Behaviour::Ready,
        files: &[
            ("Severance.S02.1080p.ATVP.WEB-DL.DDP5.1.H.264-NTb/Severance.S02E01.1080p.ATVP.WEB-DL.DDP5.1.H.264-NTb.mkv", 3_100 * MB),
            ("Severance.S02.1080p.ATVP.WEB-DL.DDP5.1.H.264-NTb/Severance.S02E02.1080p.ATVP.WEB-DL.DDP5.1.H.264-NTb.mkv", 2_800 * MB),
            ("Severance.S02.1080p.ATVP.WEB-DL.DDP5.1.H.264-NTb/Severance.S02E03.1080p.ATVP.WEB-DL.DDP5.1.H.264-NTb.mkv", 2_900 * MB),
            ("Severance.S02.1080p.ATVP.WEB-DL.DDP5.1.H.264-NTb/Sample/severance.s02e01.sample.mkv", 48 * MB),
            ("Severance.S02.1080p.ATVP.WEB-DL.DDP5.1.H.264-NTb/NTb.nfo", 4_000),
        ],
    },
    Fixture {
        id: 1002,
        name: "The.Bear.S03E05.1080p.WEB.h264-ETHEL.mkv",
        added: -2 * DAY,
        behaviour: Behaviour::Ready,
        files: &[("The.Bear.S03E05.1080p.WEB.h264-ETHEL.mkv", 1_400 * MB)],
    },
    Fixture {
        id: 1003,
        name: "Dune.Part.Two.2024.2160p.UHD.BluRay.x265-GROUP",
        added: -DAY,
        behaviour: Behaviour::Ready,
        files: &[
            ("Dune.Part.Two.2024.2160p.UHD.BluRay.x265-GROUP/Dune.Part.Two.2024.2160p.UHD.BluRay.x265-GROUP.mkv", 18 * GB),
            ("Dune.Part.Two.2024.2160p.UHD.BluRay.x265-GROUP/Subs/English.srt", 120_000),
            ("Dune.Part.Two.2024.2160p.UHD.BluRay.x265-GROUP/Sample/dune-sample.mkv", 90 * MB),
        ],
    },
    Fixture {
        id: 1004,
        name: "ubuntu-24.04.1-desktop-amd64.iso",
        added: -5 * DAY,
        behaviour: Behaviour::Ready,
        files: &[("ubuntu-24.04.1-desktop-amd64.iso", 6_100 * MB)],
    },
    Fixture {
        id: 1005,
        name: "Arcane.S01.COMPLETE.720p.NF.WEBRip.x264-GalaxyTV",
        added: -6 * DAY,
        behaviour: Behaviour::Ready,
        files: &[
            ("Arcane.S01.COMPLETE.720p.NF.WEBRip.x264-GalaxyTV/Arcane.S01E01.720p.NF.WEBRip.x264-GalaxyTV.mkv", 310 * MB),
            ("Arcane.S01.COMPLETE.720p.NF.WEBRip.x264-GalaxyTV/Arcane.S01E02.720p.NF.WEBRip.x264-GalaxyTV.mkv", 295 * MB),
            ("Arcane.S01.COMPLETE.720p.NF.WEBRip.x264-GalaxyTV/Arcane.S01E03.720p.NF.WEBRip.x264-GalaxyTV.mkv", 330 * MB),
            ("Arcane.S01.COMPLETE.720p.NF.WEBRip.x264-GalaxyTV/[TGx]Downloaded from torrentgalaxy.to .txt", 500),
        ],
    },
    Fixture {
        id: 1006,
        name: "Oppenheimer (2023) [1080p] [BluRay] [5.1] [YTS.MX]",
        added: -7 * DAY,
        behaviour: Behaviour::Ready,
        files: &[
            ("Oppenheimer (2023) [1080p] [BluRay] [5.1] [YTS.MX]/Oppenheimer.2023.1080p.BluRay.x264.AAC5.1-[YTS.MX].mp4", 2_900 * MB),
            ("Oppenheimer (2023) [1080p] [BluRay] [5.1] [YTS.MX]/Oppenheimer.2023.1080p.BluRay.x264.AAC5.1-[YTS.MX].srt", 150_000),
            ("Oppenheimer (2023) [1080p] [BluRay] [5.1] [YTS.MX]/www.YTS.MX.jpg", 53_000),
        ],
    },
    Fixture {
        id: 1007,
        name: "Some.Dead.Torrent.2019.1080p.WEB-DL",
        added: -8 * DAY,
        behaviour: Behaviour::Failed,
        files: &[],
    },
    Fixture {
        id: 1008,
        name: "Shogun.2024.S01E01.Anjin.1080p.DSNP.WEB-DL.DDP5.1.H.264-NTb.mkv",
        added: -9 * DAY,
        behaviour: Behaviour::UnlockFails,
        files: &[("Shogun.2024.S01E01.Anjin.1080p.DSNP.WEB-DL.DDP5.1.H.264-NTb.mkv", 3_400 * MB)],
    },
    Fixture {
        id: 1009,
        name: "The.Office.US.S05.DVDRip.XviD-SAiNTS",
        added: -10 * DAY,
        behaviour: Behaviour::DownloadFails,
        files: &[
            ("The.Office.US.S05.DVDRip.XviD-SAiNTS/The.Office.US.S05E01.DVDRip.XviD-SAiNTS.avi", 350 * MB),
            ("The.Office.US.S05.DVDRip.XviD-SAiNTS/The.Office.US.S05E02.DVDRip.XviD-SAiNTS.avi", 349 * MB),
        ],
    },
    Fixture {
        id: 1010,
        name: "Blade.Runner.1982.The.Final.Cut.1080p.BluRay.x264-AMIABLE",
        added: -11 * DAY,
        behaviour: Behaviour::Ready,
        files: &[("Blade.Runner.1982.The.Final.Cut.1080p.BluRay.x264-AMIABLE.mkv", 10 * GB)],
    },
    Fixture {
        id: 1011,
        name: "Planet.Earth.II.S01E01.Islands.2160p.UHD.BluRay.x265-TERMiNAL",
        added: -12 * DAY,
        behaviour: Behaviour::FilesError,
        files: &[("Planet.Earth.II.S01E01.Islands.2160p.UHD.BluRay.x265-TERMiNAL.mkv", 9 * GB)],
    },
    Fixture {
        id: 1012,
        name: "debian-12.7.0-amd64-netinst.iso",
        added: -13 * DAY,
        behaviour: Behaviour::Ready,
        files: &[("debian-12.7.0-amd64-netinst.iso", 660 * MB)],
    },
    Fixture {
        id: 1013,
        name: "Andor.S02E01.1080p.DSNP.WEB-DL.DDP5.1.H.264-NTb.mkv",
        added: 0,
        behaviour: Behaviour::ReadyAfter(60),
        files: &[("Andor.S02E01.1080p.DSNP.WEB-DL.DDP5.1.H.264-NTb.mkv", 2_600 * MB)],
    },
    Fixture {
        id: 1014,
        name: "Nosferatu.2024.1080p.WEB-DL.DDP5.1.H.264-FLUX",
        added: 120,
        behaviour: Behaviour::Ready,
        files: &[
            ("Nosferatu.2024.1080p.WEB-DL.DDP5.1.H.264-FLUX/Nosferatu.2024.1080p.WEB-DL.DDP5.1.H.264-FLUX.mkv", 6_800 * MB),
            ("Nosferatu.2024.1080p.WEB-DL.DDP5.1.H.264-FLUX/Subs/English.srt", 95_000),
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnets_appear_and_become_ready_over_time() {
        let fresh = MockAllDebrid::starting_at(unix_now());
        let magnets = fresh.magnets("k").unwrap();
        assert!(magnets.iter().all(|m| m.id != 1014), "not added yet");
        let andor = magnets.iter().find(|m| m.id == 1013).unwrap();
        assert_eq!(andor.status_code, 1);

        let later = MockAllDebrid::starting_at(unix_now() - 600);
        let magnets = later.magnets("k").unwrap();
        assert_eq!(magnets.len(), FIXTURES.len());
        assert!(magnets.iter().find(|m| m.id == 1013).unwrap().is_ready());
    }

    #[test]
    fn rejects_invalid_key() {
        let mock = MockAllDebrid::new();
        match mock.user(INVALID_CREDENTIAL) {
            Err(Error::Api(e)) => assert_eq!(e.code, "AUTH_BAD_APIKEY"),
            other => panic!("expected AUTH_BAD_APIKEY, got {other:?}"),
        }
        assert_eq!(mock.user("anything").unwrap().username, "mock-user");
    }

    #[test]
    fn lists_and_unlocks_files() {
        let mock = MockAllDebrid::new();
        let results = mock.magnet_files("k", &[1003, 1011, 9999]).unwrap();
        let files = results[0].1.as_ref().unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(results[1].1.as_ref().unwrap_err().code, "MOCK_FILES_ERROR");
        assert_eq!(results[2].1.as_ref().unwrap_err().code, "MAGNET_INVALID_ID");

        let url = mock.unlock_link("k", &files[1].link).unwrap();
        assert!(url.ends_with("/English.srt"), "{url}");

        let office = mock.magnet_files("k", &[1009]).unwrap().remove(0).1.unwrap();
        assert!(mock.unlock_link("k", &office[0].link).unwrap().ends_with(FAIL_MARKER));

        let shogun = mock.magnet_files("k", &[1008]).unwrap().remove(0).1.unwrap();
        assert!(mock.unlock_link("k", &shogun[0].link).is_err());
        assert!(mock.unlock_link("k", "https://alldebrid.com/f/other").is_err());
    }
}
