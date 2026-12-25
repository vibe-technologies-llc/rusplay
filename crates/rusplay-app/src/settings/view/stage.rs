use gpui::Context;
use rusplay_config::ConfigRole;
use rusplay_core::{FormatOffer, FormatSet};

use super::{Detected, SettingsView, field_index};
use crate::settings::schema::Section;

const STAGED_BACKEND: &str = "VAAPI on /dev/dri/renderD128 (detected)";

impl SettingsView {
    pub fn stage_section(&mut self, role: ConfigRole, section: Section, cx: &mut Context<Self>) {
        self.switch_role(role, cx);
        self.show_section(section, cx);
        self.stage_hardware();
    }

    fn stage_hardware(&mut self) {
        if let Some(probe) = &mut self.probe {
            probe.formats = Some(Ok(Detected {
                backend: STAGED_BACKEND.to_owned(),
                hardware: true,
                offer: FormatOffer {
                    formats: FormatSet::ALL,
                    ..FormatOffer::default()
                },
            }));
        }
    }

    pub fn stage_open_choice(&mut self, path: &str, cx: &mut Context<Self>) {
        self.open_choice = Some(field_index(path));
        cx.notify();
    }

    pub fn stage_search(&mut self, query: &str, cx: &mut Context<Self>) {
        let search = self.search.clone();

        search.update(cx, |field, cx| field.set_text(query, cx));
        self.search_edited(&search, cx);
    }

    pub fn stage_invalid(&mut self, path: &str, text: &str, cx: &mut Context<Self>) {
        let index = field_index(path);
        let input = self.inputs[index].clone().unwrap();

        input.update(cx, |field, cx| field.set_text(text, cx));
        self.text_edited(index, &input, cx);
        self.stage_hardware();
    }
}
