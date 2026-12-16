const LINUX_ONLY_PACKAGES: [&str; 2] = ["rusplay-va", "rusplay-vklayer"];

const HOST_PACKAGES: [&str; 4] = [
    "rusplay-capture",
    "rusplay-encode",
    "rusplay-host",
    "rusplay-hostd",
];

const PORTABLE_FEATURES: [&str; 14] = [
    "rusplay-app/cpal",
    "rusplay-app/flac",
    "rusplay-app/software",
    "rusplay-audio/cpal",
    "rusplay-audio/flac",
    "rusplay-audio/wasapi",
    "rusplay-client/cpal",
    "rusplay-client/flac",
    "rusplay-client/software",
    "rusplay-client/window",
    "rusplay-clipboard/win32",
    "rusplay-decode/software",
    "rusplay-input/gamepad",
    "rusplay-input/win32",
];

const WINDOWS_CLIENT_FEATURES: [&str; 2] = [
    "rusplay-client/mediafoundation",
    "rusplay-decode/mediafoundation",
];

const WINDOWS_HOST_FEATURES: [&str; 15] = [
    "rusplay-app/input",
    "rusplay-app/mediafoundation",
    "rusplay-app/nvenc",
    "rusplay-app/wasapi",
    "rusplay-encode/mediafoundation",
    "rusplay-encode/nvenc",
    "rusplay-host/flac",
    "rusplay-host/input",
    "rusplay-host/mediafoundation",
    "rusplay-host/nvenc",
    "rusplay-host/wasapi",
    "rusplay-hostd/flac",
    "rusplay-hostd/input",
    "rusplay-hostd/mediafoundation",
    "rusplay-hostd/nvenc",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Windows,
    MacOs,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::MacOs
        }
    }

    pub fn excluded_packages(self) -> Vec<&'static str> {
        match self {
            Self::Linux => Vec::new(),
            Self::Windows => LINUX_ONLY_PACKAGES.to_vec(),
            Self::MacOs => LINUX_ONLY_PACKAGES
                .into_iter()
                .chain(HOST_PACKAGES)
                .collect(),
        }
    }

    pub fn features(self) -> Vec<&'static str> {
        match self {
            Self::Linux => Vec::new(),
            Self::Windows => PORTABLE_FEATURES
                .into_iter()
                .chain(WINDOWS_CLIENT_FEATURES)
                .chain(WINDOWS_HOST_FEATURES)
                .collect(),
            Self::MacOs => PORTABLE_FEATURES.to_vec(),
        }
    }

    pub fn workspace_args(self) -> Vec<String> {
        let mut args = vec!["--workspace".to_owned()];

        if self == Self::Linux {
            args.push("--all-features".to_owned());
            return args;
        }

        for package in self.excluded_packages() {
            args.extend(["--exclude".to_owned(), package.to_owned()]);
        }

        args.extend(["--features".to_owned(), self.features().join(",")]);

        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTHER_PLATFORMS: [Platform; 2] = [Platform::Windows, Platform::MacOs];

    #[test]
    fn linux_builds_every_crate_with_every_feature() {
        assert_eq!(
            Platform::Linux.workspace_args(),
            ["--workspace", "--all-features"]
        );
    }

    #[test]
    fn other_platforms_leave_out_the_linux_only_crates() {
        for platform in OTHER_PLATFORMS {
            let args = platform.workspace_args();

            for package in LINUX_ONLY_PACKAGES {
                assert!(
                    args.windows(2)
                        .any(|pair| pair[0] == "--exclude" && pair[1] == package)
                );
            }

            assert!(!args.iter().any(|arg| arg == "--all-features"));
        }
    }

    #[test]
    fn windows_builds_the_host_and_macos_leaves_it_out() {
        let windows = Platform::Windows.excluded_packages();
        let macos = Platform::MacOs.excluded_packages();

        for package in HOST_PACKAGES {
            assert!(!windows.contains(&package), "{package}");
            assert!(macos.contains(&package), "{package}");
        }
    }

    #[test]
    fn the_windows_hardware_decoder_is_linted_only_on_windows() {
        let windows = Platform::Windows.features();
        let macos = Platform::MacOs.features();

        for feature in WINDOWS_CLIENT_FEATURES {
            assert!(windows.contains(&feature), "{feature}");
            assert!(!macos.contains(&feature), "{feature}");
        }
    }

    #[test]
    fn features_name_no_excluded_crate() {
        for platform in OTHER_PLATFORMS {
            let excluded = platform.excluded_packages();

            for feature in platform.features() {
                let (package, _) = feature.split_once('/').unwrap();

                assert!(!excluded.contains(&package), "{platform:?} {feature}");
            }
        }
    }

    #[test]
    fn features_name_no_linux_only_backend() {
        for platform in OTHER_PLATFORMS {
            for feature in platform.features() {
                let (_, name) = feature.split_once('/').unwrap();

                assert!(
                    ![
                        "ffmpeg", "libei", "nvdec", "pipewire", "portal", "udmabuf", "vaapi",
                        "wayland"
                    ]
                    .contains(&name),
                    "{feature}"
                );
            }
        }
    }
}
