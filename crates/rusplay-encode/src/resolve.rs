use rusplay_config::{
    AutoEncoderConfig, MediaFoundationAdapter, SvtAv1Config, VideoEncoderConfig, X264Config,
    X265Config,
};

use crate::capabilities;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreferredGpu<'a> {
    pub pci_bus_id: Option<&'a str>,
    pub luid: Option<u64>,
}

struct Candidate {
    config: VideoEncoderConfig,
    pci_bus_id: Option<String>,
    luid: Option<u64>,
    defers_to_nvenc: bool,
}

impl Candidate {
    fn is_on(&self, preferred: PreferredGpu<'_>) -> bool {
        let same_bus = preferred.pci_bus_id.is_some_and(|wanted| {
            self.pci_bus_id
                .as_deref()
                .is_some_and(|own| own.eq_ignore_ascii_case(wanted))
        });
        let same_luid = preferred.luid.is_some() && self.luid == preferred.luid;

        same_bus || same_luid
    }
}

pub fn resolve(config: &VideoEncoderConfig, preferred: PreferredGpu<'_>) -> VideoEncoderConfig {
    let VideoEncoderConfig::Auto(auto) = config else {
        return pinned(config, preferred);
    };

    ordered(hardware(auto), preferred)
        .into_iter()
        .chain(software(auto))
        .find(can_encode)
        .unwrap_or_else(|| config.clone())
}

fn pinned(config: &VideoEncoderConfig, preferred: PreferredGpu<'_>) -> VideoEncoderConfig {
    match (config, preferred.luid) {
        (VideoEncoderConfig::MediaFoundation(media), Some(luid))
            if media.adapter == MediaFoundationAdapter::Auto =>
        {
            let mut media = media.clone();

            media.adapter = MediaFoundationAdapter::Luid(luid);
            VideoEncoderConfig::MediaFoundation(media)
        }

        _ => config.clone(),
    }
}

fn can_encode(config: &VideoEncoderConfig) -> bool {
    capabilities(config).is_ok_and(|found| !found.format_set().is_empty())
}

fn ordered(mut candidates: Vec<Candidate>, preferred: PreferredGpu<'_>) -> Vec<VideoEncoderConfig> {
    candidates.sort_by_key(|candidate| !candidate.is_on(preferred));

    let last_nvenc = candidates
        .iter()
        .rposition(|candidate| matches!(candidate.config, VideoEncoderConfig::Nvenc(_)));

    if let Some(last_nvenc) = last_nvenc {
        let (mut deferred, mut kept): (Vec<_>, Vec<_>) = (Vec::new(), Vec::new());

        for (position, candidate) in candidates.into_iter().enumerate() {
            if candidate.defers_to_nvenc && position < last_nvenc {
                deferred.push(candidate);
            } else {
                kept.push(candidate);
            }
        }

        let insert_at = kept
            .iter()
            .rposition(|candidate| matches!(candidate.config, VideoEncoderConfig::Nvenc(_)))
            .map_or(0, |position| position + 1);

        kept.splice(insert_at..insert_at, deferred);
        candidates = kept;
    }

    candidates
        .into_iter()
        .map(|candidate| candidate.config)
        .collect()
}

fn hardware(auto: &AutoEncoderConfig) -> Vec<Candidate> {
    let mut candidates = vaapi(auto);

    candidates.extend(nvenc(auto));
    candidates.extend(media_foundation(auto));
    candidates
}

#[cfg(all(feature = "vaapi", target_os = "linux"))]
fn vaapi(auto: &AutoEncoderConfig) -> Vec<Candidate> {
    use rusplay_config::VaapiConfig;

    rusplay_va::render_nodes()
        .into_iter()
        .map(|node| Candidate {
            config: VideoEncoderConfig::Vaapi(VaapiConfig {
                device: node.path,
                rate_control: auto.rate_control,
                params: auto.params.clone(),
                ..VaapiConfig::default()
            }),
            pci_bus_id: node.pci_bus_id,
            luid: None,
            defers_to_nvenc: false,
        })
        .collect()
}

#[cfg(not(all(feature = "vaapi", target_os = "linux")))]
fn vaapi(_: &AutoEncoderConfig) -> Vec<Candidate> {
    Vec::new()
}

#[cfg(feature = "nvenc")]
fn nvenc(auto: &AutoEncoderConfig) -> Vec<Candidate> {
    use rusplay_config::NvencConfig;

    let Ok(driver) = rusplay_cuda::Driver::load() else {
        return Vec::new();
    };
    let count = driver.device_count().unwrap_or(0);

    (0..count)
        .map(|gpu_index| Candidate {
            config: VideoEncoderConfig::Nvenc(NvencConfig {
                gpu_index,
                rate_control: auto.rate_control,
                params: auto.params.clone(),
                ..NvencConfig::default()
            }),
            pci_bus_id: driver.pci_bus_id(gpu_index).ok(),
            luid: None,
            defers_to_nvenc: false,
        })
        .collect()
}

#[cfg(not(feature = "nvenc"))]
fn nvenc(_: &AutoEncoderConfig) -> Vec<Candidate> {
    Vec::new()
}

#[cfg(all(feature = "mediafoundation", windows))]
fn media_foundation(auto: &AutoEncoderConfig) -> Vec<Candidate> {
    use rusplay_config::MediaFoundationConfig;

    crate::mediafoundation::hardware_adapters()
        .into_iter()
        .map(|adapter| Candidate {
            config: VideoEncoderConfig::MediaFoundation(MediaFoundationConfig {
                adapter: MediaFoundationAdapter::Luid(adapter.luid),
                rate_control: auto.rate_control,
                params: auto.params.clone(),
            }),
            pci_bus_id: None,
            luid: Some(adapter.luid),
            defers_to_nvenc: adapter.is_nvidia(),
        })
        .collect()
}

#[cfg(not(all(feature = "mediafoundation", windows)))]
fn media_foundation(_: &AutoEncoderConfig) -> Vec<Candidate> {
    Vec::new()
}

fn software(auto: &AutoEncoderConfig) -> [VideoEncoderConfig; 3] {
    [
        VideoEncoderConfig::SvtAv1(SvtAv1Config {
            params: auto.params.clone(),
            ..SvtAv1Config::default()
        }),
        VideoEncoderConfig::X265(X265Config {
            params: auto.params.clone(),
            ..X265Config::default()
        }),
        VideoEncoderConfig::X264(X264Config {
            params: auto.params.clone(),
            ..X264Config::default()
        }),
    ]
}

#[cfg(test)]
mod tests {
    use rusplay_config::{MediaFoundationConfig, NvencConfig, VaapiConfig};

    use super::*;

    const NVIDIA_LUID: u64 = 0x0000_0000_0001_0a00;
    const AMD_LUID: u64 = 0x0000_0000_0001_0b00;

    fn candidate(name: &str, pci: Option<&str>) -> Candidate {
        Candidate {
            config: VideoEncoderConfig::Vaapi(VaapiConfig {
                device: name.into(),
                ..VaapiConfig::default()
            }),
            pci_bus_id: pci.map(str::to_owned),
            luid: None,
            defers_to_nvenc: false,
        }
    }

    fn nvenc_candidate(gpu_index: u32) -> Candidate {
        Candidate {
            config: VideoEncoderConfig::Nvenc(NvencConfig {
                gpu_index,
                ..NvencConfig::default()
            }),
            pci_bus_id: None,
            luid: None,
            defers_to_nvenc: false,
        }
    }

    fn media_candidate(luid: u64, nvidia: bool) -> Candidate {
        Candidate {
            config: VideoEncoderConfig::MediaFoundation(MediaFoundationConfig {
                adapter: MediaFoundationAdapter::Luid(luid),
                ..MediaFoundationConfig::default()
            }),
            pci_bus_id: None,
            luid: Some(luid),
            defers_to_nvenc: nvidia,
        }
    }

    fn preferred_bus(id: &str) -> PreferredGpu<'_> {
        PreferredGpu {
            pci_bus_id: Some(id),
            luid: None,
        }
    }

    fn preferred_luid(luid: u64) -> PreferredGpu<'static> {
        PreferredGpu {
            pci_bus_id: None,
            luid: Some(luid),
        }
    }

    fn devices(configs: &[VideoEncoderConfig]) -> Vec<String> {
        configs
            .iter()
            .map(|config| match config {
                VideoEncoderConfig::Vaapi(vaapi) => vaapi.device.display().to_string(),
                VideoEncoderConfig::Nvenc(nvenc) => format!("nvenc{}", nvenc.gpu_index),
                VideoEncoderConfig::MediaFoundation(media) => format!("mf {}", media.adapter),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn media_foundation_on_the_hosts_amd_adapter_comes_before_nvenc() {
        let candidates = vec![
            nvenc_candidate(0),
            media_candidate(NVIDIA_LUID, true),
            media_candidate(AMD_LUID, false),
        ];

        assert_eq!(
            devices(&ordered(candidates, preferred_luid(AMD_LUID))),
            [
                "mf luid:0000000000010b00",
                "nvenc0",
                "mf luid:0000000000010a00"
            ]
        );
    }

    #[test]
    fn media_foundation_on_an_nvidia_adapter_waits_for_nvenc_even_on_the_hosts_gpu() {
        let candidates = vec![
            nvenc_candidate(0),
            media_candidate(AMD_LUID, false),
            media_candidate(NVIDIA_LUID, true),
        ];

        assert_eq!(
            devices(&ordered(candidates, preferred_luid(NVIDIA_LUID))),
            [
                "nvenc0",
                "mf luid:0000000000010a00",
                "mf luid:0000000000010b00"
            ]
        );
    }

    #[test]
    fn media_foundation_on_nvidia_keeps_its_place_without_nvenc() {
        let candidates = vec![
            media_candidate(AMD_LUID, false),
            media_candidate(NVIDIA_LUID, true),
        ];

        assert_eq!(
            devices(&ordered(candidates, preferred_luid(NVIDIA_LUID))),
            ["mf luid:0000000000010a00", "mf luid:0000000000010b00"]
        );
    }

    #[test]
    fn a_pinned_media_foundation_encoder_takes_the_hosts_adapter_when_automatic() {
        let automatic = VideoEncoderConfig::MediaFoundation(MediaFoundationConfig::default());
        let indexed = VideoEncoderConfig::MediaFoundation(MediaFoundationConfig {
            adapter: MediaFoundationAdapter::Index(1),
            ..MediaFoundationConfig::default()
        });

        let VideoEncoderConfig::MediaFoundation(resolved) =
            resolve(&automatic, preferred_luid(AMD_LUID))
        else {
            panic!("the backend changed");
        };

        assert_eq!(resolved.adapter, MediaFoundationAdapter::Luid(AMD_LUID));
        assert_eq!(resolve(&automatic, PreferredGpu::default()), automatic);
        assert_eq!(resolve(&indexed, preferred_luid(AMD_LUID)), indexed);
    }

    #[test]
    fn the_gpu_the_host_renders_on_is_tried_first_and_the_rest_keep_their_order() {
        let candidates = || {
            vec![
                candidate("a", Some("0000:03:00.0")),
                candidate("b", None),
                candidate("c", Some("0000:0B:00.0")),
            ]
        };

        assert_eq!(
            devices(&ordered(candidates(), preferred_bus("0000:0b:00.0"))),
            ["c", "a", "b"]
        );
        assert_eq!(
            devices(&ordered(candidates(), PreferredGpu::default())),
            ["a", "b", "c"]
        );
    }

    #[test]
    #[cfg(any(feature = "x264", feature = "x265", feature = "svt-av1"))]
    fn auto_always_finds_an_encoder_when_a_software_one_is_compiled() {
        let resolved = resolve(&VideoEncoderConfig::default(), PreferredGpu::default());

        eprintln!("auto encoder resolved to {resolved:?}");

        assert!(!matches!(resolved, VideoEncoderConfig::Auto(_)));
        assert!(can_encode(&resolved));
    }

    #[test]
    fn a_pinned_backend_is_never_replaced() {
        let pinned = VideoEncoderConfig::X264(X264Config::default());

        assert_eq!(resolve(&pinned, preferred_bus("0000:03:00.0")), pinned);
    }

    #[test]
    fn the_software_fallbacks_carry_the_auto_parameters() {
        let mut auto = AutoEncoderConfig::default();

        auto.params.insert("keyint".to_owned(), "120".to_owned());

        assert!(software(&auto).iter().all(|config| match config {
            VideoEncoderConfig::SvtAv1(svt) => svt.params == auto.params,
            VideoEncoderConfig::X265(x265) => x265.params == auto.params,
            VideoEncoderConfig::X264(x264) => x264.params == auto.params,
            _ => false,
        }));
    }
}
