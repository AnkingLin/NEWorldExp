//! Multiplayer screen — direct-connect join form.
//!
//! The screen owns the [`NetClient`] for as long as it is connecting, so
//! the form can show progress and errors without freezing the frame:
//! [`NetClient::connect`] is asynchronous, and the screen polls its
//! events once per frame. Once the host's `Welcome` arrives the client
//! (plus the welcome payload) is handed to the app through
//! [`PendingJoinQueue`] and [`WorldAction::JoinClient`] — building the
//! `Game` needs GPU state only the app owns.
//!
//! Hosting is deliberately *not* here: it lives in the in-game pause
//! menu ("Open to LAN") so the host can keep playing while clients
//! connect.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Color32, Context};

use super::action::{PendingJoin, PendingJoinQueue, WorldAction, WorldActionQueue};
use super::screen::{Screen, Transition};
use super::{
    MENU_BUTTON_WIDTH, MENU_CTA_HEIGHT, MENU_MAX_WIDTH, MENU_PADDING, MENU_ROW_HEIGHT,
    MENU_ROW_SPACING, t,
};
use crate::config::Config;
use crate::core::net::DEFAULT_PORT;
use crate::core::net::client::{ClientEvent, NetClient};
use crate::core::net::protocol::{PROTOCOL_VERSION, ServerMessage};
use crate::core::net::transport::{parse_address, sanitize_player_name};
use crate::globalization::I18n;
use crate::ui;
use crate::ui::widgets::{
    Aligned, Alignment, Button, CrossAxisSize, Flex, FlexItem, Label, MainAxisSize, Padding, Sizer,
    Spacer, TextEdit,
};

/// Join attempts are abandoned after this long without a welcome.
const JOIN_TIMEOUT: Duration = Duration::from_secs(12);

/// One in-flight connection attempt.
struct JoinAttempt {
    client: NetClient,
    started: Instant,
}

pub struct MultiplayerScreen {
    config: Arc<Mutex<Config>>,
    i18n: Arc<Mutex<I18n>>,
    /// World-action mailbox: [`WorldAction::JoinClient`] wakes the app.
    actions: Arc<WorldActionQueue>,
    /// Where the completed handshake is parked for the app.
    joins: Arc<PendingJoinQueue>,
    address: String,
    name: String,
    attempt: Option<JoinAttempt>,
    error: Option<String>,
}

impl MultiplayerScreen {
    pub fn new(
        config: Arc<Mutex<Config>>,
        i18n: Arc<Mutex<I18n>>,
        actions: Arc<WorldActionQueue>,
        joins: Arc<PendingJoinQueue>,
    ) -> Self {
        let (address, name) = config
            .lock()
            .map(|cfg| (cfg.mp_address.clone(), cfg.player_name.clone()))
            .unwrap_or_else(|_| ("127.0.0.1".to_owned(), "Player".to_owned()));
        Self {
            config,
            i18n,
            actions,
            joins,
            address,
            name,
            attempt: None,
            error: None,
        }
    }

    /// Start (or restart) a connection attempt from the form contents.
    fn begin_connect(&mut self) {
        let name = sanitize_player_name(&self.name);
        self.name = name.clone();
        let address_text = self.address.trim().to_owned();
        let addr = match parse_address(&address_text, DEFAULT_PORT) {
            Ok(addr) => addr,
            Err(err) => {
                self.error = Some(self.format_error(&err.to_string()));
                return;
            }
        };
        if let Ok(mut cfg) = self.config.lock() {
            cfg.player_name = name.clone();
            cfg.mp_address = address_text;
        }
        self.error = None;
        self.attempt = Some(JoinAttempt {
            client: NetClient::connect(addr, name),
            started: Instant::now(),
        });
    }

    fn format_error(&self, detail: &str) -> String {
        let template = t(&self.i18n, "NEWorld.mp.failed");
        if template.is_empty() {
            format!("Connection failed: {detail}")
        } else {
            template.replace("{0}", detail)
        }
    }

    /// Drain client events. Returns a completed welcome when the handshake
    /// finished successfully.
    fn poll_attempt(&mut self, events_out: &mut Vec<ClientEvent>) {
        if let Some(attempt) = self.attempt.as_ref() {
            events_out.extend(attempt.client.poll());
        }
    }
}

impl Screen for MultiplayerScreen {
    fn title(&self) -> &'static str {
        "Multiplayer"
    }

    fn show(&mut self, ctx: &Context) -> Transition {
        let caption = t(&self.i18n, "NEWorld.mp.caption");
        let address_hint = t(&self.i18n, "NEWorld.mp.address_hint");
        let name_hint = t(&self.i18n, "NEWorld.mp.name_hint");
        let join_label = t(&self.i18n, "NEWorld.mp.join");
        let back_label = t(&self.i18n, "NEWorld.mp.back");
        let connecting_label = t(&self.i18n, "NEWorld.mp.connecting");
        let hint_label = t(&self.i18n, "NEWorld.mp.hint");

        let mut join_clicked = false;
        let mut back_clicked = false;
        let mut address_submitted = false;
        let mut name_submitted = false;

        // ---- consume connection events before building the UI ----
        let mut events = Vec::new();
        self.poll_attempt(&mut events);
        let mut welcome = None;
        let mut failure = None;
        for event in events {
            match event {
                ClientEvent::Message(ServerMessage::Welcome(w)) => welcome = Some(w),
                ClientEvent::Message(_) => {}
                ClientEvent::Disconnected(reason) => failure = Some(reason),
                ClientEvent::Connected => {}
            }
        }
        if let Some(reason) = failure {
            self.attempt = None;
            self.error = Some(self.format_error(&reason));
        }
        if let Some(welcome) = welcome {
            if welcome.protocol != PROTOCOL_VERSION {
                self.attempt = None;
                self.error = Some(
                    t(&self.i18n, "NEWorld.mp.protocol")
                        .replace("{0}", &welcome.protocol.to_string())
                        .replace("{1}", &PROTOCOL_VERSION.to_string()),
                );
            } else if let Some(attempt) = self.attempt.take() {
                self.joins.submit(PendingJoin {
                    client: attempt.client,
                    welcome,
                });
                self.actions.submit(WorldAction::JoinClient);
            }
        }
        if let Some(attempt) = self.attempt.as_ref()
            && attempt.started.elapsed() > JOIN_TIMEOUT
        {
            self.attempt = None;
            self.error = Some(self.format_error("timed out waiting for the host's welcome"));
        }

        // ---- layout ----
        let connecting = self.attempt.is_some();
        let status_line = if connecting {
            connecting_label.clone()
        } else {
            hint_label.clone()
        };

        let mut body_items: Vec<FlexItem> = vec![
            FlexItem::new(Sizer::height(
                MENU_ROW_HEIGHT,
                Aligned::center(Label::new(&caption).heading()),
            )),
            FlexItem::new(Spacer::height(MENU_ROW_SPACING)),
            FlexItem::new(Sizer::height(
                MENU_ROW_HEIGHT,
                TextEdit::new(&mut self.address)
                    .hint(address_hint)
                    .submitted(&mut address_submitted),
            )),
            FlexItem::new(Spacer::height(MENU_ROW_SPACING)),
            FlexItem::new(Sizer::height(
                MENU_ROW_HEIGHT,
                TextEdit::new(&mut self.name)
                    .hint(name_hint)
                    .submitted(&mut name_submitted),
            )),
            FlexItem::new(Spacer::height(MENU_ROW_SPACING)),
        ];
        if let Some(err) = &self.error {
            body_items.push(FlexItem::new(Sizer::height(
                MENU_ROW_HEIGHT,
                Aligned::center(Label::new(err).color(Color32::LIGHT_RED)),
            )));
        } else if !status_line.is_empty() {
            body_items.push(FlexItem::new(Sizer::height(
                MENU_ROW_HEIGHT,
                Aligned::center(Label::new(&status_line)),
            )));
        }
        body_items.push(FlexItem::new(Spacer::height(MENU_ROW_SPACING)));
        body_items.push(FlexItem::new(Sizer::height(
            MENU_CTA_HEIGHT,
            Aligned::center(Sizer::new(
                MENU_BUTTON_WIDTH,
                MENU_CTA_HEIGHT,
                Button::new(&join_label)
                    .primary()
                    .enabled(!connecting)
                    .clicked(&mut join_clicked),
            )),
        )));
        body_items.push(FlexItem::new(Spacer::height(MENU_ROW_SPACING)));
        body_items.push(FlexItem::new(Sizer::height(
            MENU_ROW_HEIGHT,
            Aligned::center(Sizer::new(
                MENU_BUTTON_WIDTH,
                MENU_ROW_HEIGHT,
                Flex::row(vec![FlexItem::flex(
                    1.0,
                    Button::new(&back_label).clicked(&mut back_clicked),
                )])
                .main_size(MainAxisSize::Max)
                .cross_size(CrossAxisSize::Max),
            )),
        )));

        let body = Flex::column(body_items)
            .main_size(MainAxisSize::Min)
            .cross_size(CrossAxisSize::Max);
        let root = Aligned::new(
            Alignment::Center,
            Padding::all(MENU_PADDING, Sizer::width(MENU_MAX_WIDTH, body)),
        );
        ui::show(ctx, root);

        // ---- transitions ----
        if back_clicked {
            self.attempt = None;
            return Transition::Pop;
        }
        if (join_clicked || address_submitted || name_submitted) && !connecting {
            self.begin_connect();
        }
        Transition::None
    }
}
