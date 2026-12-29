use bloom_models::{MediaSource, MediaStream};
use bloom_policy::versions::{
    VersionAffinity, VersionPreference, first_part_versions, preferred_version, select_version,
    version_options, version_subtitle,
};

use crate::{source, video};

const HIGHEST: VersionPreference = VersionPreference::HighestQuality;

fn id(source: Option<&MediaSource>) -> &str {
    source.map_or("", |source| &source.id)
}

#[test]
fn selects_versions_by_forced_id_and_affinity() {
    let first = source(
        "first",
        "1080p",
        "/media/show/1080/ep.mkv",
        vec![video("SDR")],
    );
    let same_folder = source(
        "folder",
        "Other",
        "/media/show/4k/next.mkv",
        vec![video("HDR10")],
    );
    let same_name = source("name", "1080P", "/elsewhere/next.mkv", vec![video("SDR")]);
    let av1 = MediaStream {
        codec: "av1".into(),
        ..video("SDR")
    };
    let same_signature = source("signature", "Different", "/third/next.mkv", vec![av1]);
    let sources = [&first, &same_folder, &same_name, &same_signature];
    let select = |forced, previous: Option<&VersionAffinity>| {
        id(select_version(&sources, forced, previous, HIGHEST))
    };

    let mut previous = VersionAffinity {
        name: "1080p".into(),
        signature: VersionAffinity::of(&first).signature,
        ..VersionAffinity::of(&same_folder)
    };
    assert_eq!(select(Some("signature"), Some(&previous)), "signature");
    assert_eq!(select(None, Some(&previous)), "folder");
    // A forced ID the file does not have falls through.
    assert_eq!(select(Some("gone"), Some(&previous)), "folder");

    previous.folder.clear();
    assert_eq!(select(None, Some(&previous)), "first");
    previous.name = "Other".into();
    assert_eq!(select(None, Some(&previous)), "folder");
    previous.name.clear();
    previous.signature = VersionAffinity::of(&same_signature).signature;
    assert_eq!(select(None, Some(&previous)), "signature");

    // Without affinity the preference decides: the only HDR source.
    assert_eq!(select(None, None), "folder");
    assert_eq!(select_version(&[], None, Some(&previous), HIGHEST), None);
}

#[test]
fn a_folder_that_every_version_shares_does_not_decide() {
    // The C++ took the first one here.
    for folder in ["", "/media/show/season 1/"] {
        let path = |file: &str| if folder.is_empty() { String::new() } else { format!("{folder}{file}") };
        let hd = source("hd", "1080p", &path("1.mkv"), vec![video("SDR")]);
        let uhd = source("uhd", "4K", &path("2.mkv"), vec![video("HDR10")]);
        let mut previous = VersionAffinity::of(&uhd);
        let select = |previous: &VersionAffinity, preference| {
            id(select_version(&[&hd, &uhd], None, Some(previous), preference)).to_owned()
        };
        assert_eq!(select(&previous, HIGHEST), "uhd");
        previous.name = "Episode 1".into();
        assert_eq!(select(&previous, HIGHEST), "uhd", "by what the files are");
        previous.signature.clear();
        assert_eq!(select(&previous, HIGHEST), "uhd", "by the preference");
    }
}

#[test]
fn folders_are_compared_cleaned() {
    let folder = |path| VersionAffinity::of(&source("s", "", path, vec![])).folder;
    assert_eq!(folder("/Media//Show/./x/../4K/a.mkv"), "/media/show/4k");
    assert_eq!(folder("/a.mkv"), "/");
}

fn version(id: &str, size: (i32, i32), range: &str, bit_rate: i64, bytes: i64) -> MediaSource {
    let stream = MediaStream {
        width: size.0,
        height: size.1,
        ..video(range)
    };
    MediaSource {
        bit_rate,
        size: bytes,
        ..source(id, id, &format!("/media/{id}.mkv"), vec![stream])
    }
}

#[test]
fn ranks_versions_by_preference() {
    const HD: (i32, i32) = (1920, 1080);
    const UHD: (i32, i32) = (3840, 2160);
    let hd = version("hd", HD, "SDR", 8_000_000, 4_000_000_000);
    let uhd_sdr = version("uhd-sdr", UHD, "SDR", 40_000_000, 30_000_000_000);
    let uhd_hdr = version("uhd-hdr", UHD, "HDR10", 30_000_000, 25_000_000_000);
    let unknown = version("unknown", (0, 0), "", 0, 0);
    let sources = [&unknown, &hd, &uhd_sdr, &uhd_hdr];
    let pick = |sources: &[&MediaSource], preference| {
        id(preferred_version(sources, preference)).to_owned()
    };

    // Resolution first, then HDR beats a higher bitrate.
    assert_eq!(pick(&sources, HIGHEST), "uhd-hdr");
    assert_eq!(pick(&sources, VersionPreference::Ask), "uhd-hdr");
    // A source without a size never counts as the smallest.
    assert_eq!(pick(&sources, VersionPreference::Smallest), "hd");

    // Without sizes, the bitrate.
    let without_size = |source: &MediaSource| MediaSource {
        size: 0,
        ..source.clone()
    };
    let (uhd, small) = (without_size(&uhd_hdr), without_size(&hd));
    assert_eq!(pick(&[&uhd, &small], VersionPreference::Smallest), "hd");

    // Ties keep the server's order.
    let copy = MediaSource {
        id: "hd-copy".into(),
        ..hd.clone()
    };
    assert_eq!(pick(&[&hd, &copy], HIGHEST), "hd");
    assert_eq!(pick(&[&hd, &copy], VersionPreference::Smallest), "hd");
    assert_eq!(pick(&[], VersionPreference::Smallest), "");
}

#[test]
fn filters_multipart_sources() {
    let part = |id, presentation_part_index| MediaSource {
        presentation_part_index,
        ..source(id, "", "", vec![])
    };
    let sources = [part("two", 2), part("one-a", 1), part("one-b", 1)];
    let ids: Vec<_> = first_part_versions(&sources)
        .iter()
        .map(|s| &s.id)
        .collect();
    assert_eq!(ids, ["one-a", "one-b"]);
    let single = [part("a", 0), part("b", 0)];
    assert_eq!(first_part_versions(&single).len(), 2);
}

#[test]
fn builds_version_subtitles() {
    let stream = MediaStream {
        width: 3840,
        height: 2160,
        codec: "hevc".into(),
        profile: "Main 10".into(),
        ..video("HDR10")
    };
    let source = MediaSource {
        container: "mkv".into(),
        bit_rate: 25_000_000,
        ..source("source", "", "", vec![stream])
    };
    assert_eq!(
        version_subtitle(&source),
        "3840x2160 • HDR10 • HEVC • Main 10 • MKV • 25.0 Mbps"
    );
}

#[test]
fn builds_version_options() {
    let sources = [
        source("v1", " 1080p ", "/a.mkv", vec![]),
        source("", "broken", "/b.mkv", vec![]),
        source("v2", "4K", "/c.mkv", vec![]),
    ];
    let sources: Vec<_> = sources.iter().collect();
    let options = version_options(&sources, "v2");
    let shown: Vec<_> = options
        .iter()
        .map(|o| (&*o.id, &*o.title, o.selected))
        .collect();
    assert_eq!(shown, [("v1", "1080p", false), ("v2", "4K", true)]);
    assert!(
        version_options(&sources, "")
            .iter()
            .all(|option| !option.selected)
    );
}
