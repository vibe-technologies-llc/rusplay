use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

use crate::{
    error::XtaskError,
    process::{at_root, capture, run},
};

const CASES_FILE: &str = "cases.txt";
const REPORTED_FRAME: &str = "frame:2 ";
const SCORE_KEY: &str = "lavfi.xpsnr.xpsnr";

pub fn reference(directory: &Path) -> Result<(), XtaskError> {
    fs::create_dir_all(directory).map_err(|source| XtaskError::CreateDirectory {
        path: directory.to_path_buf(),
        source,
    })?;

    let directory = directory
        .canonicalize()
        .map_err(|source| XtaskError::Read {
            path: directory.to_path_buf(),
            source,
        })?;

    run(at_root("cargo")
        .args([
            "nextest",
            "run",
            "--cargo-quiet",
            "-p",
            "rusplay-core",
            "--run-ignored",
            "only",
            "write_xpsnr_fixtures",
        ])
        .env("RUSPLAY_XPSNR_FIXTURE_DIR", &directory)
        .stdout(Stdio::null()))?;

    let cases_path = directory.join(CASES_FILE);
    let cases = fs::read_to_string(&cases_path).map_err(|source| XtaskError::Read {
        path: cases_path.clone(),
        source,
    })?;

    for (index, line) in cases.lines().enumerate() {
        let Ok([name, size, format, fps]) =
            <[&str; 4]>::try_from(line.split_whitespace().collect::<Vec<_>>())
        else {
            return Err(XtaskError::MalformedCase {
                path: cases_path,
                line: index + 1,
            });
        };

        let scores = scores(&directory, name, size, format, fps)?;

        println!("{name} {}", scores.join(" "));
    }

    Ok(())
}

fn scores(
    directory: &Path,
    name: &str,
    size: &str,
    format: &str,
    fps: &str,
) -> Result<Vec<String>, XtaskError> {
    let input = |suffix: &str| {
        [
            "-f".to_owned(),
            "rawvideo".to_owned(),
            "-pix_fmt".to_owned(),
            format.to_owned(),
            "-s".to_owned(),
            size.to_owned(),
            "-framerate".to_owned(),
            fps.to_owned(),
            "-i".to_owned(),
            format!("{name}.{suffix}.yuv"),
        ]
    };

    let output = capture(
        Command::new("ffmpeg")
            .current_dir(directory)
            .args(["-nostdin", "-hide_banner", "-loglevel", "error"])
            .args(input("src"))
            .args(input("rec"))
            .args([
                "-lavfi",
                "[0:v][1:v]xpsnr,metadata=print:file=-",
                "-f",
                "null",
                "-",
            ]),
    )?;

    let scores = parse_scores(&String::from_utf8_lossy(&output.stdout));

    if scores.is_empty() {
        return Err(XtaskError::ScoresMissing {
            name: name.to_owned(),
        });
    }

    Ok(scores)
}

fn parse_scores(metadata: &str) -> Vec<String> {
    metadata
        .lines()
        .skip_while(|line| !line.starts_with(REPORTED_FRAME))
        .filter(|line| line.contains(SCORE_KEY))
        .filter_map(|line| line.split('=').nth(1))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_come_from_the_reported_frame_on() {
        let metadata = "\
frame:1    pts:1    pts_time:0.04
lavfi.xpsnr.xpsnr.y=10.0
frame:2    pts:2    pts_time:0.08
lavfi.xpsnr.xpsnr.y=34.303249
lavfi.xpsnr.xpsnr.u=40.5
lavfi.xpsnr.xpsnr.v=41.25
";

        assert_eq!(parse_scores(metadata), ["34.303249", "40.5", "41.25"]);
    }

    #[test]
    fn metadata_without_the_reported_frame_has_no_scores() {
        assert_eq!(
            parse_scores("frame:0 pts:0\nlavfi.xpsnr.xpsnr.y=1.0\n"),
            Vec::<String>::new()
        );
    }
}
