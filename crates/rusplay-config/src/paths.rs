use std::{
    env,
    path::{Path, PathBuf},
};

use crate::ConfigError;

const CONFIG_DIRECTORY: &str = "rusplay";
const HOME_CONFIG_DIRECTORY: &str = ".config";
const APPLE_SUPPORT_DIRECTORY: [&str; 2] = ["Library", "Application Support"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigRole {
    Client,
    Host,
}

impl ConfigRole {
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Client => "client.toml",
            Self::Host => "host.toml",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectoryConvention {
    Xdg,
    Apple,
    Windows,
}

impl DirectoryConvention {
    pub const NATIVE: Self = if cfg!(target_os = "macos") {
        Self::Apple
    } else if cfg!(windows) {
        Self::Windows
    } else {
        Self::Xdg
    };

    pub const fn config_home_variables(self) -> &'static str {
        match self {
            Self::Xdg | Self::Apple => "XDG_CONFIG_HOME nor HOME",
            Self::Windows => "XDG_CONFIG_HOME nor APPDATA",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigEnvironment {
    pub xdg_config_home: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub app_data: Option<PathBuf>,
}

impl ConfigEnvironment {
    pub fn from_process() -> Self {
        Self {
            xdg_config_home: env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            home: env::var_os("HOME").map(PathBuf::from),
            app_data: env::var_os("APPDATA").map(PathBuf::from),
        }
    }

    pub fn rooted_at(config_home: PathBuf) -> Self {
        Self {
            xdg_config_home: Some(config_home),
            ..Self::default()
        }
    }

    pub fn candidates(&self, role: ConfigRole) -> Vec<PathBuf> {
        self.candidates_under(DirectoryConvention::NATIVE, role)
    }

    fn candidates_under(&self, convention: DirectoryConvention, role: ConfigRole) -> Vec<PathBuf> {
        let xdg = absolute(self.xdg_config_home.as_deref());
        let native = match convention {
            DirectoryConvention::Xdg => {
                absolute(self.home.as_deref()).map(|home| home.join(HOME_CONFIG_DIRECTORY))
            }

            DirectoryConvention::Apple => absolute(self.home.as_deref()).map(|home| {
                APPLE_SUPPORT_DIRECTORY
                    .iter()
                    .fold(home, |path, part| path.join(part))
            }),
            DirectoryConvention::Windows => absolute(self.app_data.as_deref()),
        };

        let mut candidates: Vec<PathBuf> = xdg
            .into_iter()
            .chain(native)
            .map(|base| base.join(CONFIG_DIRECTORY).join(role.file_name()))
            .collect();

        candidates.dedup();

        candidates
    }

    pub fn config_path(&self, role: ConfigRole) -> Result<PathBuf, ConfigError> {
        self.config_path_where(role, Path::is_file)
    }

    pub fn config_path_where(
        &self,
        role: ConfigRole,
        exists: impl Fn(&Path) -> bool,
    ) -> Result<PathBuf, ConfigError> {
        let candidates = self.candidates(role);

        candidates
            .iter()
            .find(|path| exists(path))
            .or_else(|| candidates.first())
            .cloned()
            .ok_or(ConfigError::NoConfigHome {
                variables: DirectoryConvention::NATIVE.config_home_variables(),
            })
    }
}

fn absolute(path: Option<&Path>) -> Option<PathBuf> {
    path.filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from(if cfg!(windows) { r"C:\" } else { "/" })
    }

    fn environment(xdg: Option<&str>, home: Option<&str>) -> ConfigEnvironment {
        ConfigEnvironment {
            xdg_config_home: xdg.map(|path| root().join(path)),
            home: home.map(|path| root().join(path)),
            app_data: None,
        }
    }

    fn file(path: &str) -> PathBuf {
        root().join(path)
    }

    const XDG_CLIENT: &str = "xdg/rusplay/client.toml";
    const HOME_CLIENT: &str = "home/user/.config/rusplay/client.toml";
    const HOME_HOST: &str = "home/user/.config/rusplay/host.toml";

    fn existing(files: &[&str]) -> impl Fn(&Path) -> bool {
        let files: Vec<PathBuf> = files.iter().map(|path| file(path)).collect();

        move |path| files.iter().any(|file| file == path)
    }

    fn xdg_candidates(environment: &ConfigEnvironment, role: ConfigRole) -> Vec<PathBuf> {
        environment.candidates_under(DirectoryConvention::Xdg, role)
    }

    #[test]
    fn candidates_list_xdg_before_home() {
        let candidates = xdg_candidates(
            &environment(Some("xdg"), Some("home/user")),
            ConfigRole::Client,
        );

        assert_eq!(candidates, [file(XDG_CLIENT), file(HOME_CLIENT)]);
    }

    #[test]
    fn xdg_config_home_is_preferred_when_nothing_exists() {
        let path = environment(Some("xdg"), Some("home/user"))
            .config_path_where(ConfigRole::Client, existing(&[]))
            .unwrap();

        assert_eq!(path, file(XDG_CLIENT));
    }

    #[test]
    fn xdg_file_wins_when_both_exist() {
        let path = environment(Some("xdg"), Some("home/user"))
            .config_path_where(ConfigRole::Client, existing(&[XDG_CLIENT, HOME_CLIENT]))
            .unwrap();

        assert_eq!(path, file(XDG_CLIENT));
    }

    #[test]
    fn home_is_the_xdg_fallback() {
        let candidates = xdg_candidates(&environment(None, Some("home/user")), ConfigRole::Host);

        assert_eq!(candidates, [file(HOME_HOST)]);
    }

    #[test]
    fn relative_directories_are_ignored() {
        for xdg in ["relative", ""] {
            let environment = ConfigEnvironment {
                xdg_config_home: Some(PathBuf::from(xdg)),
                home: Some(root().join("home/user")),
                app_data: None,
            };

            assert_eq!(
                xdg_candidates(&environment, ConfigRole::Client),
                [file(HOME_CLIENT)]
            );
        }
    }

    #[test]
    fn identical_candidates_collapse() {
        let candidates = xdg_candidates(
            &environment(Some("home/user/.config"), Some("home/user")),
            ConfigRole::Host,
        );

        assert_eq!(candidates, [file(HOME_HOST)]);
    }

    #[test]
    fn apple_uses_application_support_after_xdg() {
        let candidates = environment(Some("xdg"), Some("Users/user"))
            .candidates_under(DirectoryConvention::Apple, ConfigRole::Client);

        assert_eq!(
            candidates,
            [
                file(XDG_CLIENT),
                file("Users/user/Library/Application Support/rusplay/client.toml")
            ]
        );
    }

    #[test]
    fn windows_uses_app_data_after_xdg() {
        let environment = ConfigEnvironment {
            xdg_config_home: None,
            home: Some(root().join("home/user")),
            app_data: Some(root().join("AppData/Roaming")),
        };

        assert_eq!(
            environment.candidates_under(DirectoryConvention::Windows, ConfigRole::Host),
            [file("AppData/Roaming/rusplay/host.toml")]
        );
    }

    #[test]
    fn a_rooted_environment_resolves_under_its_root_everywhere() {
        let environment = ConfigEnvironment::rooted_at(root().join("scratch"));

        assert_eq!(
            environment.candidates(ConfigRole::Client).first(),
            Some(&file("scratch/rusplay/client.toml"))
        );
    }

    #[test]
    fn no_directory_is_an_error() {
        let result = ConfigEnvironment::default().config_path(ConfigRole::Client);

        assert!(matches!(result, Err(ConfigError::NoConfigHome { .. })));
    }
}
