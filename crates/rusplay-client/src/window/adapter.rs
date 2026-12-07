use std::{
    fs,
    path::{Path, PathBuf},
};

use rusplay_config::{MediaFoundationAdapter, MediaFoundationDecoderConfig, VideoDecoderConfig};
use rusplay_decode::PresentingGpu;

use crate::ClientError;

const DRM_CLASS_DIRECTORY: &str = "/sys/class/drm";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    Preferred,
    Candidate(usize),
    Mismatch,
}

fn pick<T: PartialEq>(decoder: &T, preferred: Option<&T>, candidates: &[Option<T>]) -> Pick {
    let Some(preferred) = preferred else {
        return Pick::Preferred;
    };

    if preferred == decoder {
        return Pick::Preferred;
    }

    candidates
        .iter()
        .position(|candidate| candidate.as_ref() == Some(decoder))
        .map_or(Pick::Mismatch, Pick::Candidate)
}

fn bus_id(adapter: &wgpu::Adapter) -> Option<String> {
    Some(adapter.get_info().device_pci_bus_id).filter(|pci| !pci.is_empty())
}

#[cfg(windows)]
fn luid(adapter: &wgpu::Adapter) -> Option<u64> {
    rusplay_scale::adapter_luid(adapter)
}

#[cfg(not(windows))]
fn luid(_adapter: &wgpu::Adapter) -> Option<u64> {
    None
}

fn presentable(instance: &wgpu::Instance, surface: &wgpu::Surface<'_>) -> Vec<wgpu::Adapter> {
    pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()))
        .into_iter()
        .filter(|adapter| adapter.is_surface_supported(surface))
        .collect()
}

fn pci_address_of(render_node: &Path, drm_class_directory: &Path) -> Option<String> {
    let node = fs::canonicalize(render_node).ok()?;
    let name = node.file_name()?;
    let device = fs::canonicalize(drm_class_directory.join(name).join("device")).ok()?;

    device
        .file_name()
        .and_then(|address| address.to_str())
        .map(str::to_ascii_lowercase)
}

fn vaapi_render_node(decoder: &VideoDecoderConfig) -> Option<PathBuf> {
    match decoder {
        VideoDecoderConfig::Vaapi(vaapi) if !vaapi.copy_output => Some(vaapi.device.clone()),
        VideoDecoderConfig::Auto(_)
        | VideoDecoderConfig::Vaapi(_)
        | VideoDecoderConfig::Nvdec(_)
        | VideoDecoderConfig::MediaFoundation(_)
        | VideoDecoderConfig::Software(_) => None,
    }
}

pub(crate) struct Chosen {
    pub adapter: wgpu::Adapter,
    pub decoder: VideoDecoderConfig,
}

pub(crate) fn choose(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'_>,
    decoder: &VideoDecoderConfig,
) -> Result<Chosen, ClientError> {
    let preferred = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: Some(surface),
        ..wgpu::RequestAdapterOptions::default()
    }))
    .map_err(ClientError::WindowAdapter)?;
    let presenting = PresentingGpu {
        pci_bus_id: bus_id(&preferred),
        luid: luid(&preferred),
    };
    let decoder = rusplay_decode::resolve(
        &on_presenting_adapter(decoder, presenting.luid),
        &presenting,
    );

    let adapter = adapter_for(instance, surface, preferred, &decoder)?;

    Ok(Chosen { adapter, decoder })
}

fn on_presenting_adapter(decoder: &VideoDecoderConfig, luid: Option<u64>) -> VideoDecoderConfig {
    match (decoder, luid) {
        (
            VideoDecoderConfig::MediaFoundation(MediaFoundationDecoderConfig {
                adapter: MediaFoundationAdapter::Auto,
            }),
            Some(luid),
        ) => VideoDecoderConfig::MediaFoundation(MediaFoundationDecoderConfig {
            adapter: MediaFoundationAdapter::Luid(luid),
        }),
        _ => decoder.clone(),
    }
}

fn adapter_for(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'_>,
    preferred: wgpu::Adapter,
    decoder: &VideoDecoderConfig,
) -> Result<wgpu::Adapter, ClientError> {
    #[cfg(all(feature = "mediafoundation", windows))]
    if let VideoDecoderConfig::MediaFoundation(media_foundation) = decoder {
        return media_foundation_adapter(instance, surface, preferred, media_foundation.adapter);
    }

    let Some(device) = vaapi_render_node(decoder) else {
        return Ok(preferred);
    };
    let Some(node_pci) = pci_address_of(&device, Path::new(DRM_CLASS_DIRECTORY)) else {
        return Ok(preferred);
    };

    let presentable = presentable(instance, surface);
    let addresses: Vec<Option<String>> = presentable.iter().map(bus_id).collect();
    let preferred_pci = bus_id(&preferred);

    match pick(&node_pci, preferred_pci.as_ref(), &addresses) {
        Pick::Preferred => Ok(preferred),
        Pick::Candidate(index) => Ok(presentable.into_iter().nth(index).unwrap_or(preferred)),
        Pick::Mismatch => Err(ClientError::DecoderAdapterMismatch {
            device,
            decoder_pci: node_pci,
            adapter_pci: preferred_pci.unwrap_or_default(),
        }),
    }
}

#[cfg(all(feature = "mediafoundation", windows))]
fn media_foundation_adapter(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'_>,
    preferred: wgpu::Adapter,
    adapter: MediaFoundationAdapter,
) -> Result<wgpu::Adapter, ClientError> {
    let decoder_luid = rusplay_decode::adapter_luid(adapter)?;
    let presentable = presentable(instance, surface);
    let luids: Vec<Option<u64>> = presentable.iter().map(luid).collect();

    match pick(&decoder_luid, luid(&preferred).as_ref(), &luids) {
        Pick::Preferred => Ok(preferred),
        Pick::Candidate(index) => Ok(presentable.into_iter().nth(index).unwrap_or(preferred)),
        Pick::Mismatch => Err(ClientError::MediaFoundationAdapterMismatch {
            adapter,
            decoder_luid,
        }),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    use super::*;

    fn addresses(list: &[&str]) -> Vec<Option<String>> {
        list.iter()
            .map(|address| Some((*address).to_owned()).filter(|address| !address.is_empty()))
            .collect()
    }

    fn address(text: &str) -> String {
        text.to_owned()
    }

    #[test]
    fn the_preferred_adapter_on_the_decoders_gpu_is_kept() {
        let candidates = addresses(&["0000:03:00.0", "0000:65:00.0"]);

        assert_eq!(
            pick(
                &address("0000:03:00.0"),
                Some(&address("0000:03:00.0")),
                &candidates
            ),
            Pick::Preferred
        );
    }

    #[test]
    fn another_presentable_adapter_on_the_decoders_gpu_is_chosen() {
        let candidates = addresses(&["0000:65:00.0", "0000:03:00.0"]);

        assert_eq!(
            pick(
                &address("0000:03:00.0"),
                Some(&address("0000:65:00.0")),
                &candidates
            ),
            Pick::Candidate(1)
        );
    }

    #[test]
    fn a_decoder_gpu_that_cannot_present_is_a_mismatch() {
        let candidates = addresses(&["0000:65:00.0"]);

        assert_eq!(
            pick(
                &address("0000:03:00.0"),
                Some(&address("0000:65:00.0")),
                &candidates
            ),
            Pick::Mismatch
        );
    }

    #[test]
    fn an_adapter_without_a_bus_id_is_trusted() {
        let candidates = addresses(&[""]);

        assert_eq!(
            pick(&address("0000:03:00.0"), None, &candidates),
            Pick::Preferred
        );
    }

    #[test]
    fn a_media_foundation_decoder_follows_its_adapter_luid() {
        let candidates = [Some(0x51_u64), None, Some(0x77)];

        assert_eq!(pick(&0x77, Some(&0x77), &candidates), Pick::Preferred);
        assert_eq!(pick(&0x77, Some(&0x51), &candidates), Pick::Candidate(2));
        assert_eq!(pick(&0x99, Some(&0x51), &candidates), Pick::Mismatch);
    }

    #[test]
    fn an_automatic_media_foundation_adapter_becomes_the_presenting_one() {
        let automatic =
            VideoDecoderConfig::MediaFoundation(MediaFoundationDecoderConfig::default());
        let pinned = VideoDecoderConfig::MediaFoundation(MediaFoundationDecoderConfig {
            adapter: MediaFoundationAdapter::Index(1),
        });

        assert_eq!(
            on_presenting_adapter(&automatic, Some(0x77)),
            VideoDecoderConfig::MediaFoundation(MediaFoundationDecoderConfig {
                adapter: MediaFoundationAdapter::Luid(0x77),
            })
        );
        assert_eq!(on_presenting_adapter(&automatic, None), automatic);
        assert_eq!(on_presenting_adapter(&pinned, Some(0x77)), pinned);
    }

    #[cfg(unix)]
    #[test]
    fn the_pci_address_comes_from_the_class_directory() {
        let root = std::env::temp_dir().join(format!("rusplay-adapter-{}", std::process::id()));
        let pci = root.join("devices/pci0000:00/0000:00:01.1/0000:03:00.A");
        let class = root.join("class/drm/renderD128");
        let node = root.join("dev/renderD128");

        fs::create_dir_all(&pci).unwrap();
        fs::create_dir_all(&class).unwrap();
        fs::create_dir_all(root.join("dev")).unwrap();
        symlink(&pci, class.join("device")).unwrap();
        fs::write(&node, b"").unwrap();

        let address = pci_address_of(&node, &root.join("class/drm"));
        let missing = pci_address_of(&root.join("dev/renderD999"), &root.join("class/drm"));

        fs::remove_dir_all(&root).unwrap();

        assert_eq!(address.as_deref(), Some("0000:03:00.a"));
        assert_eq!(missing, None);
    }
}
