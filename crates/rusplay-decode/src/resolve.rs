use rusplay_config::{
    MediaFoundationAdapter, MediaFoundationDecoderConfig, NvdecDecoderConfig,
    SoftwareDecoderConfig, VaapiDecoderConfig, VideoDecoderConfig,
};

use crate::capabilities;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Node {
    path: std::path::PathBuf,
    pci_bus_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Device {
    gpu_index: u32,
    pci_bus_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresentingGpu {
    pub pci_bus_id: Option<String>,
    pub luid: Option<u64>,
}

impl PresentingGpu {
    fn is_known(&self) -> bool {
        self.pci_bus_id.is_some() || self.luid.is_some()
    }
}

struct Hardware<'a> {
    nodes: &'a [Node],
    devices: &'a [Device],
    adapters: &'a [u64],
}

pub fn resolve(config: &VideoDecoderConfig, presenting_gpu: &PresentingGpu) -> VideoDecoderConfig {
    if !matches!(config, VideoDecoderConfig::Auto(_)) {
        return config.clone();
    }

    let hardware = Hardware {
        nodes: &render_nodes(),
        devices: &cuda_devices(),
        adapters: &dxgi_adapters(),
    };

    candidates(&hardware, presenting_gpu)
        .into_iter()
        .find(can_decode)
        .unwrap_or_else(|| config.clone())
}

fn can_decode(config: &VideoDecoderConfig) -> bool {
    capabilities(config).is_ok_and(|found| !found.formats().is_empty())
}

fn is_on(pci_bus_id: Option<&str>, gpu: &PresentingGpu) -> bool {
    pci_bus_id
        .zip(gpu.pci_bus_id.as_deref())
        .is_some_and(|(own, presenting)| own.eq_ignore_ascii_case(presenting))
}

fn candidates(hardware: &Hardware<'_>, gpu: &PresentingGpu) -> Vec<VideoDecoderConfig> {
    let vaapi = |node: &Node, copy_output| {
        VideoDecoderConfig::Vaapi(VaapiDecoderConfig {
            device: node.path.clone(),
            copy_output,
        })
    };
    let nvdec = |device: &Device| {
        VideoDecoderConfig::Nvdec(NvdecDecoderConfig {
            gpu_index: device.gpu_index,
        })
    };
    let media_foundation = |luid: &u64| {
        VideoDecoderConfig::MediaFoundation(MediaFoundationDecoderConfig {
            adapter: MediaFoundationAdapter::Luid(*luid),
        })
    };
    let software = VideoDecoderConfig::Software(SoftwareDecoderConfig::default());

    if !gpu.is_known() {
        return hardware
            .nodes
            .iter()
            .map(|node| vaapi(node, false))
            .chain(hardware.devices.iter().map(nvdec))
            .chain(hardware.adapters.iter().map(media_foundation))
            .chain([software])
            .collect();
    }

    let (local_nodes, other_nodes): (Vec<&Node>, Vec<&Node>) = hardware
        .nodes
        .iter()
        .partition(|node| is_on(node.pci_bus_id.as_deref(), gpu));
    let (local_devices, other_devices): (Vec<&Device>, Vec<&Device>) = hardware
        .devices
        .iter()
        .partition(|device| is_on(device.pci_bus_id.as_deref(), gpu));
    let local_adapters = hardware
        .adapters
        .iter()
        .filter(|luid| gpu.luid == Some(**luid));

    local_nodes
        .into_iter()
        .map(|node| vaapi(node, false))
        .chain(local_devices.into_iter().map(nvdec))
        .chain(local_adapters.map(media_foundation))
        .chain(other_devices.into_iter().map(nvdec))
        .chain(other_nodes.into_iter().map(|node| vaapi(node, true)))
        .chain([software])
        .collect()
}

#[cfg(all(feature = "vaapi", target_os = "linux"))]
fn render_nodes() -> Vec<Node> {
    rusplay_va::render_nodes()
        .into_iter()
        .map(|node| Node {
            path: node.path,
            pci_bus_id: node.pci_bus_id,
        })
        .collect()
}

#[cfg(not(all(feature = "vaapi", target_os = "linux")))]
fn render_nodes() -> Vec<Node> {
    Vec::new()
}

#[cfg(feature = "nvdec")]
fn cuda_devices() -> Vec<Device> {
    let Ok(driver) = rusplay_cuda::Driver::load() else {
        return Vec::new();
    };

    (0..driver.device_count().unwrap_or(0))
        .map(|gpu_index| Device {
            gpu_index,
            pci_bus_id: driver.pci_bus_id(gpu_index).ok(),
        })
        .collect()
}

#[cfg(not(feature = "nvdec"))]
fn cuda_devices() -> Vec<Device> {
    Vec::new()
}

#[cfg(all(feature = "mediafoundation", windows))]
fn dxgi_adapters() -> Vec<u64> {
    (0..)
        .map_while(|index| crate::adapter_luid(MediaFoundationAdapter::Index(index)).ok())
        .collect()
}

#[cfg(not(all(feature = "mediafoundation", windows)))]
fn dxgi_adapters() -> Vec<u64> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: &str = "0000:03:00.0";
    const OTHER: &str = "0000:0b:00.0";

    fn node(name: &str, pci: Option<&str>) -> Node {
        Node {
            path: name.into(),
            pci_bus_id: pci.map(str::to_owned),
        }
    }

    fn device(gpu_index: u32, pci: &str) -> Device {
        Device {
            gpu_index,
            pci_bus_id: Some(pci.to_owned()),
        }
    }

    fn on(pci: &str) -> PresentingGpu {
        PresentingGpu {
            pci_bus_id: Some(pci.to_owned()),
            luid: None,
        }
    }

    fn describe(configs: &[VideoDecoderConfig]) -> Vec<String> {
        configs
            .iter()
            .map(|config| match config {
                VideoDecoderConfig::Vaapi(vaapi) if vaapi.copy_output => {
                    format!("vaapi {} copy", vaapi.device.display())
                }

                VideoDecoderConfig::Vaapi(vaapi) => format!("vaapi {}", vaapi.device.display()),
                VideoDecoderConfig::Nvdec(nvdec) => format!("nvdec {}", nvdec.gpu_index),

                VideoDecoderConfig::MediaFoundation(media_foundation) => {
                    format!("media-foundation {}", media_foundation.adapter)
                }

                VideoDecoderConfig::Software(_) => "software".to_owned(),
                VideoDecoderConfig::Auto(_) => "auto".to_owned(),
            })
            .collect()
    }

    #[test]
    fn decoders_on_the_presenting_gpu_come_first_and_other_vaapi_nodes_copy_through_the_cpu() {
        let nodes = [
            node("other", Some(OTHER)),
            node("unknown", None),
            node("local", Some("0000:03:00.0")),
        ];
        let devices = [device(0, OTHER), device(1, LOCAL)];

        assert_eq!(
            describe(&candidates(
                &Hardware {
                    nodes: &nodes,
                    devices: &devices,
                    adapters: &[],
                },
                &on(LOCAL)
            )),
            [
                "vaapi local",
                "nvdec 1",
                "nvdec 0",
                "vaapi other copy",
                "vaapi unknown copy",
                "software",
            ]
        );
    }

    #[test]
    fn without_a_window_every_node_is_tried_in_order_then_nvdec_then_software() {
        let nodes = [node("first", Some(LOCAL)), node("second", None)];
        let devices = [device(0, OTHER)];

        assert_eq!(
            describe(&candidates(
                &Hardware {
                    nodes: &nodes,
                    devices: &devices,
                    adapters: &[],
                },
                &PresentingGpu::default()
            )),
            ["vaapi first", "vaapi second", "nvdec 0", "software"]
        );
    }

    #[test]
    fn only_the_media_foundation_adapter_that_presents_is_tried_after_local_nvdec() {
        let devices = [device(0, OTHER), device(1, LOCAL)];
        let adapters = [0x51, 0x77, 0x99];
        let presenting = PresentingGpu {
            pci_bus_id: Some(LOCAL.to_owned()),
            luid: Some(0x77),
        };

        assert_eq!(
            describe(&candidates(
                &Hardware {
                    nodes: &[],
                    devices: &devices,
                    adapters: &adapters,
                },
                &presenting
            )),
            [
                "nvdec 1",
                "media-foundation luid:0000000000000077",
                "nvdec 0",
                "software"
            ]
        );
    }

    #[test]
    fn an_adapter_known_only_by_its_luid_still_picks_its_media_foundation_decoder() {
        let adapters = [0x51, 0x77];
        let presenting = PresentingGpu {
            pci_bus_id: None,
            luid: Some(0x51),
        };

        assert_eq!(
            describe(&candidates(
                &Hardware {
                    nodes: &[],
                    devices: &[],
                    adapters: &adapters,
                },
                &presenting
            )),
            ["media-foundation luid:0000000000000051", "software"]
        );
    }

    #[test]
    fn without_a_window_every_media_foundation_adapter_is_tried_before_software() {
        let adapters = [0x51, 0x77];

        assert_eq!(
            describe(&candidates(
                &Hardware {
                    nodes: &[],
                    devices: &[device(0, OTHER)],
                    adapters: &adapters,
                },
                &PresentingGpu::default()
            )),
            [
                "nvdec 0",
                "media-foundation luid:0000000000000051",
                "media-foundation luid:0000000000000077",
                "software"
            ]
        );
    }

    #[test]
    #[cfg(feature = "software")]
    fn auto_always_finds_a_decoder_when_the_software_one_is_compiled() {
        let resolved = resolve(&VideoDecoderConfig::default(), &PresentingGpu::default());

        eprintln!("auto decoder resolved to {resolved:?}");

        assert!(!matches!(resolved, VideoDecoderConfig::Auto(_)));
        assert!(can_decode(&resolved));
    }

    #[test]
    fn a_pinned_decoder_is_never_replaced() {
        let pinned = VideoDecoderConfig::Nvdec(NvdecDecoderConfig { gpu_index: 2 });

        assert_eq!(resolve(&pinned, &on(LOCAL)), pinned);
    }
}
