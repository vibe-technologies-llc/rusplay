use std::{net::SocketAddr, time::Duration};

use gpui::Context;
use rusplay_client::{
    DiscoveredHost, HostId as AnnouncedHostId, LinkTestOutcome, LinkTestPhase, LinkTestProgress,
    LinkTestResult, PeerRecord, PeerSecret,
};
use rusplay_config::{HostProfile, PointerMode, PresentMode};

use super::HostsView;
use crate::hosts::{
    link_test::LinkTestState,
    model::{HostEntry, HostList},
};

const PORT: u16 = 47800;
const STAGED_PIN: &str = "482913";

struct Announce {
    name: &'static str,
    address: [u8; 4],
    busy: bool,
}

const SAVED: [(&str, [u8; 4], bool); 4] = [
    ("Workstation", [192, 168, 1, 20], true),
    ("Living room PC", [192, 168, 1, 34], true),
    ("Render node", [192, 168, 1, 52], true),
    ("Old laptop", [192, 168, 1, 77], false),
];
const ANNOUNCED: [Announce; 3] = [
    Announce {
        name: "Workstation",
        address: [192, 168, 1, 20],
        busy: false,
    },
    Announce {
        name: "Render node",
        address: [192, 168, 1, 52],
        busy: true,
    },
    Announce {
        name: "studio-mini",
        address: [192, 168, 1, 61],
        busy: false,
    },
];

fn discovered(position: u8, announce: &Announce) -> DiscoveredHost {
    DiscoveredHost {
        address: SocketAddr::from((announce.address, PORT)),
        name: announce.name.to_owned(),
        busy: announce.busy,
        id: AnnouncedHostId([position + 1; 16]),
    }
}

impl HostsView {
    pub fn stage_empty(&mut self, cx: &mut Context<Self>) {
        self.scan = None;
        self.hosts = HostList::new(PORT);
        self.settle(cx);
    }

    pub fn stage_list(&mut self, cx: &mut Context<Self>) {
        let mut hosts = HostList::new(PORT);

        for (position, (name, address, paired)) in (0_u8..).zip(SAVED) {
            let index = hosts
                .add(name, &SocketAddr::from((address, PORT)).to_string())
                .unwrap();
            let id = hosts.entries()[index].id;

            if paired {
                let secret = PeerSecret::from_bytes([position; 32]);

                hosts.remember_peer(id, PeerRecord::new(name, secret).unwrap());
            }
        }

        let announced: Vec<_> = (0_u8..)
            .zip(&ANNOUNCED)
            .map(|(position, announce)| discovered(position, announce))
            .collect();

        hosts.merge_discovered(&announced);

        self.scan = None;
        self.hosts = hosts;
        self.stage_selection("Workstation", cx);
    }

    pub fn stage_selection(&mut self, name: &str, cx: &mut Context<Self>) {
        let index = self.hosts.find(name).unwrap();

        self.hosts.select(index);
        self.settle(cx);
    }

    pub fn stage_adding(&mut self, cx: &mut Context<Self>) {
        self.open_adding(cx);
    }

    pub fn stage_overrides(&mut self, cx: &mut Context<Self>) {
        let index = self.hosts.selected_index().unwrap();

        self.hosts.set_profile(
            index,
            HostProfile {
                present_mode: Some(PresentMode::Immediate),
                pointer_mode: Some(PointerMode::Relative),
                ..HostProfile::default()
            },
        );
        cx.notify();
    }

    pub fn stage_pin(&mut self, cx: &mut Context<Self>) {
        self.pin_input
            .update(cx, |input, cx| input.set_text(STAGED_PIN, cx));
    }

    pub fn stage_link_running(&mut self, cx: &mut Context<Self>) {
        self.link_test = Some(LinkTestState::Running {
            host: self.staged_host().id,
            progress: Some(LinkTestProgress {
                step: 4,
                max_steps: 11,
                phase: LinkTestPhase::Ramp,
                kbps: 160_000,
                last: None,
                clean_kbps: Some(80_000),
            }),
        });
        cx.notify();
    }

    pub fn stage_link_result(&mut self, cx: &mut Context<Self>) {
        self.link_test = Some(LinkTestState::Done {
            host: self.staged_host().id,
            result: LinkTestResult {
                clean_kbps: 640_000,
                suggested_kbps: 512_000,
                outcome: LinkTestOutcome::Measured,
                rtt: Some(Duration::from_micros(400)),
                steps: Vec::new(),
                stray_probes: 0,
                paired: None,
            },
        });
        cx.notify();
    }

    pub fn staged_host(&self) -> HostEntry {
        self.hosts.selected().unwrap().clone()
    }
}
