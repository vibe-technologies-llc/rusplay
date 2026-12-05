const LINUX_ONLY_PACKAGES: [&str; 5] = [
    "rusplay-capture",
    "rusplay-encode",
    "rusplay-host",
    "rusplay-hostd",
    "rusplay-va",
];

const PORTABLE_FEATURES: [&str; 11] = [
    "rusplay-app/cpal",
    "rusplay-app/flac",
    "rusplay-app/software",
    "rusplay-audio/cpal",
    "rusplay-audio/flac",
    "rusplay-client/cpal",
    "rusplay-client/flac",
    "rusplay-client/software",
    "rusplay-client/window",
    "rusplay-decode/software",
    "rusplay-input/gamepad",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Portable,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Portable
        }
    }

    pub fn workspace_args(self) -> Vec<String> {
        let mut args = vec!["--workspace".to_owned()];

        match self {
            Self::Linux => args.push("--all-features".to_owned()),
            Self::Portable => {
                for package in LINUX_ONLY_PACKAGES {
                    args.extend(["--exclude".to_owned(), package.to_owned()]);
                }
                args.extend(["--features".to_owned(), PORTABLE_FEATURES.join(",")]);
            }
        }

        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_builds_every_crate_with_every_feature() {
        assert_eq!(
            Platform::Linux.workspace_args(),
            ["--workspace", "--all-features"]
        );
    }

    #[test]
    fn other_platforms_leave_out_the_linux_only_crates() {
        let args = Platform::Portable.workspace_args();

        for package in LINUX_ONLY_PACKAGES {
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == "--exclude" && pair[1] == package)
            );
        }

        assert!(!args.iter().any(|arg| arg == "--all-features"));
    }

    #[test]
    fn portable_features_name_no_linux_only_crate() {
        for feature in PORTABLE_FEATURES {
            let (package, _) = feature.split_once('/').unwrap();

            assert!(!LINUX_ONLY_PACKAGES.contains(&package), "{feature}");
        }
    }

    #[test]
    fn portable_features_name_no_linux_only_backend() {
        for feature in PORTABLE_FEATURES {
            let (_, name) = feature.split_once('/').unwrap();

            assert!(
                ![
                    "ffmpeg", "libei", "nvdec", "pipewire", "portal", "udmabuf", "vaapi", "wayland"
                ]
                .contains(&name),
                "{feature}"
            );
        }
    }
}
