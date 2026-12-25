use gpui::{AppContext, Context, Entity, Window};

use super::{ActiveStream, Page, RusplayApp};
use crate::{
    host_page::HostPageView, hosts::HostsView, notice::Notice, settings::SettingsView,
    stream::StreamView,
};

impl RusplayApp {
    pub fn stage_hosts(
        &mut self,
        cx: &mut Context<Self>,
        stage: impl FnOnce(&mut HostsView, &mut Context<HostsView>),
    ) {
        self.page = Page::Hosts;
        self.hosts.update(cx, stage);
        cx.notify();
    }

    pub fn stage_hosting(
        &mut self,
        cx: &mut Context<Self>,
        stage: impl FnOnce(&mut HostPageView, &mut Context<HostPageView>),
    ) {
        self.page = Page::Hosting;
        self.hosts.update(cx, HostsView::stage_list);
        self.hosting.update(cx, stage);
        cx.notify();
    }

    pub fn stage_settings(
        &mut self,
        cx: &mut Context<Self>,
        stage: impl FnOnce(&mut SettingsView, &mut Context<SettingsView>),
    ) {
        self.page = Page::Settings;
        self.hosts.update(cx, HostsView::stage_list);
        self.settings.as_ref().unwrap().update(cx, stage);
        cx.notify();
    }

    pub fn stage_stream(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        stage: impl FnOnce(&mut StreamView, &mut Context<StreamView>),
    ) {
        self.hosts.update(cx, HostsView::stage_list);

        let host = self.hosts.read(cx).staged_host();
        let view: Entity<StreamView> = cx.new(|cx| StreamView::staged(host, window, cx));

        view.update(cx, stage);

        let events = cx.subscribe(&view, |_, _, _, _| {});

        self.stream = Some(ActiveStream {
            view,
            settings_open: false,
            _events: events,
        });
        self.sync_settings_streaming(cx);
        cx.notify();
    }

    pub fn stage_stream_settings(&mut self, cx: &mut Context<Self>) {
        self.stream.as_mut().unwrap().settings_open = true;
        cx.notify();
    }

    pub fn stage_notice(&mut self, notice: Notice) {
        self.notice = Some(notice);
    }
}
