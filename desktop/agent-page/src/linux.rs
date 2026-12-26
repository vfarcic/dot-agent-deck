//! WebKitGTK. Every view gets its own web process, as each has its own context.

use std::rc::Rc;

use gtk::prelude::*;
use webkit2gtk::{SettingsExt, WebViewExt};
use wry::{
    ProxyConfig, ProxyEndpoint, WebView, WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix,
};

use crate::protections::Boundary;
use crate::{Bounds, Core, End, OpenError, Page};

/// The overlay the app's own webview is the base of ([`overlay_over`]).
pub type Host<'a> = &'a gtk::Overlay;

/// Puts `view`, the app's own webview, into an overlay that pages can be laid
/// over, in the place it had in its box.
pub fn overlay_over(view: &impl IsA<gtk::Widget>) -> Option<gtk::Overlay> {
    let parent = view.parent()?.downcast::<gtk::Box>().ok()?;
    parent.remove(view);
    let overlay = gtk::Overlay::new();
    overlay.add(view);
    parent.pack_start(&overlay, true, true, 0);
    overlay.show_all();
    Some(overlay)
}

pub(crate) struct View {
    webview: WebView,
    /// Holds the view at its place: an overlay lays a child out by its margins.
    holder: gtk::Box,
}

impl View {
    pub(crate) fn open(host: Host<'_>, page: &Page, core: &Rc<Core>) -> Result<Self, OpenError> {
        let mut builder = crate::shape(WebViewBuilder::new(), core, page);
        if core.protections.hold(Boundary::DeadProxy) {
            builder = builder.with_proxy_config(ProxyConfig::Http(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port: "1".into(),
            }));
        }
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        holder.set_halign(gtk::Align::Start);
        holder.set_valign(gtk::Align::Start);
        host.add_overlay(&holder);
        let webview = match builder.build_gtk(&holder) {
            Ok(webview) => webview,
            Err(error) => {
                host.remove(&holder);
                return Err(OpenError::Failed(error.to_string()));
            }
        };
        let view = Self { webview, holder };
        let inner = view.webview.webview();
        let Some(settings) = WebViewExt::settings(&inner) else {
            return Err(OpenError::Unprotected(
                "This page has scripts, and the web engine did not let DOT Deck restrict it.",
            ));
        };
        settings.set_enable_webrtc(!core.protections.hold(Boundary::WebRtc));
        settings.set_enable_fullscreen(!core.protections.hold(Boundary::Fullscreen));
        settings.set_enable_dns_prefetching(false);
        settings.set_enable_developer_extras(false);
        // The sandbox already keeps `alert` and its kin from showing; were one to
        // ask, no dialog of the page's opens over the app.
        inner.connect_script_dialog(|_, _| true);
        let id = core.id;
        inner.connect_web_process_terminated(move |_, _| crate::end(id, End::Crashed));
        view.set_bounds(page.bounds);
        view.holder.show_all();
        Ok(view)
    }

    pub(crate) fn load(&self, url: &str) -> wry::Result<()> {
        self.webview.load_url(url)
    }

    /// Calls `answered` once the page's script yields. Not through Wry, which
    /// drops the callback of a script it is given before the page has loaded.
    pub(crate) fn ask(&self, answered: impl Fn() + 'static) {
        let nothing: Option<&gtk::gio::Cancellable> = None;
        self.webview
            .webview()
            .evaluate_javascript("1", None, None, nothing, move |_| answered());
    }

    pub(crate) fn end_process(&self) {
        self.webview.webview().terminate_web_process();
    }

    pub(crate) fn set_bounds(&self, bounds: Bounds) {
        let pixels = |length: f64| length.round().max(0.0) as i32;
        self.holder.set_margin_start(pixels(bounds.x));
        self.holder.set_margin_top(pixels(bounds.y));
        self.holder
            .set_size_request(pixels(bounds.width), pixels(bounds.height));
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        self.holder.set_visible(visible);
    }
}

impl Drop for View {
    fn drop(&mut self) {
        if let Some(parent) = self
            .holder
            .parent()
            .and_then(|parent| parent.downcast::<gtk::Container>().ok())
        {
            parent.remove(&self.holder);
        }
    }
}
