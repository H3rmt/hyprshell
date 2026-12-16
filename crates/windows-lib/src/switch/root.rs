use crate::data::{SortConfig, collect_data};
use crate::next::{find_next_client, find_next_workspace};
#[cfg(feature = "live_windows")]
use crate::shared::refresh_captures;
use crate::shared::{Workspaces, WorkspacesInit, WorkspacesInput, WorkspacesOutput};
use crate::switch::clients::ClientsOutput;
use core_lib::{Active, ByFirst, ClientId, Direction, HyprlandData, SWITCH_NAMESPACE, WorkspaceId};
use exec_lib::switch::{switch_client, switch_workspace};
#[cfg(feature = "live_windows")]
use exec_lib::wayland_capture::CaptureManager;
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};
use regex::Regex;
use relm4::adw::glib::ControlFlow;
use relm4::adw::gtk;
use relm4::adw::gtk::glib;
use relm4::adw::prelude::*;
use relm4::gtk::gdk::{Key, ModifierType};
use relm4::gtk::{EventControllerKey, Orientation, SelectionMode};
use relm4::prelude::*;
use std::time::Duration;
use tracing::{debug, error, trace, warn};

const KILL_TIMEOUT: Duration = Duration::from_millis(200);
#[cfg(feature = "live_windows")]
const THUMBNAIL_BURST_MS: u64 = 8;

#[derive(Debug)]
pub struct SwitchRoot {
    general: config_lib::WindowsGeneral,
    switch: config_lib::Switch,
    open: bool,
    data: SwitchData,
    // gtk
    window: gtk::ApplicationWindow,
    controller: Option<gtk::EventController>,
    /// Regex for removing HTML tags from strings
    remove_html: Regex,
    /// Factory for workspace mode (workspaces)
    items: FactoryVecDeque<Workspaces>,
    /// Factory for non-workspace mode (clients)
    clients_only: FactoryVecDeque<crate::switch::clients::Clients>,

    #[cfg(feature = "live_windows")]
    live_thumbnails: bool,
    #[cfg(feature = "live_windows")]
    live_thumbnails_icons: bool,

    #[cfg(feature = "live_windows")]
    capture_manager: Option<CaptureManager>,
    #[cfg(feature = "live_windows")]
    timer_handle: Option<glib::SourceId>,
    #[cfg(feature = "live_windows")]
    thumbnail_refresh_ms: u64,
    #[cfg(feature = "live_windows")]
    thumbnail_burst: bool,
}

#[derive(Debug)]
pub enum SwitchRootInput {
    SetSwitch(config_lib::Switch),
    SetGeneral(config_lib::WindowsGeneral),
    OpenSwitch(Direction),
    Switch(Direction),
    CloseSwitch(bool),
    CloseCurrentItem,
    ClickedWorkspace(WorkspaceId),
    ClickedClient(ClientId),
    ReloadSwitch,
    #[cfg(feature = "live_windows")]
    RefreshThumbnails,
}

#[derive(Debug)]
pub struct SwitchRootInit {
    pub general: config_lib::WindowsGeneral,
    pub switch: config_lib::Switch,
    pub thumbnail_refresh_ms: u64,
}

#[derive(Debug)]
pub enum SwitchRootOutput {}

#[relm4::component(pub)]
impl SimpleComponent for SwitchRoot {
    type Init = SwitchRootInit;
    type Input = SwitchRootInput;
    type Output = SwitchRootOutput;

    view! {
        #[root]
        gtk::ApplicationWindow {
            set_css_classes: &["window"],
            set_default_size: (100, 100),
            match model.switch.switch_workspaces {
                true => {
                    #[local_ref]
                    itemsw -> gtk::FlowBox {
                        set_css_classes: &["monitor"],
                        set_selection_mode: SelectionMode::None,
                        set_orientation: Orientation::Horizontal,
                        #[watch]
                        set_max_children_per_line: u32::from(model.general.items_per_row),
                        #[watch]
                        set_min_children_per_line: u32::from(model.general.items_per_row),
                    }
                }
                false => {
                    #[local_ref]
                    clients_only_w -> gtk::FlowBox {
                        set_css_classes: &["monitor"],
                        set_selection_mode: SelectionMode::None,
                        set_orientation: Orientation::Horizontal,
                        #[watch]
                        set_max_children_per_line: u32::from(model.general.items_per_row),
                        #[watch]
                        set_min_children_per_line: u32::from(model.general.items_per_row),
                    }
                }
            }
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        trace!("Initializing SwitchRoot");

        let items: FactoryVecDeque<Workspaces> = FactoryVecDeque::builder()
            .launch(gtk::FlowBox::default())
            .forward(sender.input_sender(), |msg| match msg {
                WorkspacesOutput::Clicked(ws) => SwitchRootInput::ClickedWorkspace(ws),
                WorkspacesOutput::ClickedC(id) => SwitchRootInput::ClickedClient(id),
            });

        let clients_only: FactoryVecDeque<crate::switch::clients::Clients> =
            FactoryVecDeque::builder()
                .launch(gtk::FlowBox::default())
                .forward(sender.input_sender(), |msg| match msg {
                    ClientsOutput::Clicked(id) => SwitchRootInput::ClickedClient(id),
                });

        let model = Self {
            general: init.general,
            switch: init.switch,
            open: false,
            window: root.clone(),
            controller: None,
            remove_html: Regex::new(r"<[^>]*>").expect("invalid regex"),
            data: SwitchData::default(),
            items,
            clients_only,
            #[cfg(feature = "live_windows")]
            live_thumbnails: std::env::var_os("HYPRSHELL_EXPERIMENTAL").is_some_and(|v| v == "1"),
            #[cfg(feature = "live_windows")]
            live_thumbnails_icons: std::env::var_os("HYPRSHELL_EXPERIMENTAL_ICONS")
                .is_none_or(|v| v != "0"),
            #[cfg(feature = "live_windows")]
            capture_manager: None,
            #[cfg(feature = "live_windows")]
            timer_handle: None,
            #[cfg(feature = "live_windows")]
            thumbnail_refresh_ms: init.thumbnail_refresh_ms,
            #[cfg(feature = "live_windows")]
            thumbnail_burst: false,
        };

        let itemsw: gtk::FlowBox = model.items.widget().clone();
        let clients_only_w: gtk::FlowBox = model.clients_only.widget().clone();
        let widgets = view_output!();

        let window = &root;
        window.init_layer_shell();
        window.set_namespace(Some(SWITCH_NAMESPACE));
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        sender
            .input_sender()
            .emit(SwitchRootInput::SetSwitch(model.switch.clone()));
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        trace!("switch::root::update: {message:?}");
        match message {
            SwitchRootInput::SetSwitch(switch) => {
                self.switch = switch;
                self.setup_keyboard_controller(&sender);
            }
            SwitchRootInput::SetGeneral(general) => {
                self.general = general;
                self.setup_keyboard_controller(&sender);
            }
            SwitchRootInput::OpenSwitch(direction) => {
                if self.open {
                    sender
                        .input_sender()
                        .emit(SwitchRootInput::Switch(direction));
                } else {
                    self.open = true;
                    self.open_switch(direction, &sender);
                }
            }
            SwitchRootInput::Switch(direction) => {
                if self.open {
                    self.navigate(direction);
                } else {
                    trace!("not open");
                }
            }
            SwitchRootInput::CloseSwitch(do_switch) => {
                if self.open {
                    self.open = false;
                    self.close_switch(do_switch);
                } else {
                    trace!("not open");
                }
            }
            SwitchRootInput::CloseCurrentItem => {
                if self.open {
                    self.close_item();
                } else {
                    trace!("not open");
                }
                sender.input_sender().emit(SwitchRootInput::ReloadSwitch);
            }
            SwitchRootInput::ClickedClient(id) => {
                if self.open {
                    self.data.active.client = Some(id);
                    sender
                        .input_sender()
                        .emit(SwitchRootInput::CloseSwitch(true));
                }
            }
            SwitchRootInput::ClickedWorkspace(id) => {
                if self.open {
                    let monitor = self
                        .data
                        .hypr_data
                        .workspaces
                        .find_by_first(&id)
                        .map_or(self.data.active.monitor, |workspace| workspace.monitor);
                    self.data.active = Active {
                        client: None,
                        workspace: id,
                        monitor,
                    };
                    sender
                        .input_sender()
                        .emit(SwitchRootInput::CloseSwitch(true));
                }
            }
            SwitchRootInput::ReloadSwitch => {
                if self.open {
                    self.reload_switch();
                } else {
                    trace!("not open");
                }
            }
            #[cfg(feature = "live_windows")]
            SwitchRootInput::RefreshThumbnails => self.refresh_thumbnails(&sender),
        }
    }
}

impl SwitchRoot {
    fn setup_keyboard_controller(&mut self, sender: &ComponentSender<Self>) {
        let forward: Option<Vec<_>> = self
            .switch
            .forward_keys()
            .iter()
            .map(|key| Key::from_name(key.as_ref()))
            .collect();
        let reverse: Option<Vec<_>> = self
            .switch
            .reverse_keys
            .iter()
            .map(|key| Key::from_name(key.as_ref()))
            .collect();
        let Some((forward, reverse, kill_key)) = forward
            .zip(reverse)
            .zip(Key::from_name(self.switch.kill_key.to_string()))
            .map(|((forward, reverse), kill_key)| (forward, reverse, kill_key))
        else {
            error!("Invalid switch keyboard configuration");
            return;
        };
        let key_controller = EventControllerKey::new();
        let event_sender = sender.clone();
        key_controller.connect_key_pressed(move |controller, key, keycode, state| {
            trace!("Key pressed: {key:?}");
            let unshifted = state
                .contains(ModifierType::SHIFT_MASK)
                .then(|| {
                    let event = controller.current_event()?;
                    let event = event.downcast_ref::<gtk::gdk::KeyEvent>()?;
                    let group = i32::try_from(event.layout()).ok()?;
                    controller
                        .widget()?
                        .display()
                        .translate_key(keycode, state & !ModifierType::SHIFT_MASK, group)
                        .map(|(base, _, _, _)| base)
                })
                .flatten();
            let key = shifted_forward_key(key, unshifted, state, &forward);
            handle_key(key, state, &forward, &reverse, kill_key, &event_sender)
        });
        if let Some(controller) = self.controller.take() {
            self.window.remove_controller(&controller);
        }
        self.window.add_controller(key_controller.clone());
        self.controller = Some(key_controller.upcast());
    }

    #[allow(unused_variables)]
    fn open_switch(&mut self, direction: Direction, sender: &ComponentSender<Self>) {
        let (hypr_data, active_prev) = match collect_data(&SortConfig {
            filter_current_monitor: self.switch.filter_by_current_monitor,
            filter_current_workspace: self.switch.filter_by_current_workspace,
            filter_same_class: self.switch.filter_by_same_class,
            sort_recent: true,
            exclude_workspaces: if self.switch.exclude_workspaces.is_empty() {
                None
            } else {
                Some(self.switch.exclude_workspaces.clone())
            },
        }) {
            Ok(data) => data,
            Err(e) => {
                error!("Failed to collect data: {}", e);
                return;
            }
        };

        let active = if self.switch.switch_workspaces {
            find_next_workspace(
                direction,
                true,
                &hypr_data,
                active_prev,
                self.general.items_per_row,
            )
        } else {
            find_next_client(
                direction,
                true,
                &hypr_data,
                active_prev,
                self.general.items_per_row,
            )
        };
        self.data = SwitchData {
            active,
            hypr_data: hypr_data.clone(),
        };

        trace!("Showing window {:?}", self.window.id());
        self.window.set_visible(true);
        self.window.grab_focus();

        if self.switch.switch_workspaces {
            self.populate_workspace_mode(&hypr_data, self.general.scale, self.data.active);
        } else {
            self.populate_clients_only_mode(&hypr_data, self.general.scale, self.data.active);
        }

        #[cfg(feature = "live_windows")]
        if self.live_thumbnails {
            self.capture_manager = CaptureManager::new().map_err(|e| error!("{e}")).ok();
            self.thumbnail_burst = true;
            let sender = sender.clone();
            self.timer_handle = Some(glib::timeout_add_local(
                Duration::from_millis(THUMBNAIL_BURST_MS),
                move || {
                    if sender
                        .input_sender()
                        .send(SwitchRootInput::RefreshThumbnails)
                        .is_err()
                    {
                        warn!("Failed to send refresh thumbnails");
                        return ControlFlow::Break;
                    }
                    ControlFlow::Continue
                },
            ));
        }
    }

    fn populate_workspace_mode(&mut self, hypr_data: &HyprlandData, scale: f64, active: Active) {
        let mut lock = self.items.guard();
        lock.clear();

        for (wid, workspace_data) in &hypr_data.workspaces {
            if !workspace_data.any_client_enabled {
                trace!("skipping workspace {} with no enabled clients", wid);
                continue;
            }
            // Get clients for this workspace
            let workspace_clients: Vec<_> = hypr_data
                .clients
                .iter()
                .filter(|(_, client)| client.workspace == *wid && client.enabled)
                .map(|(id, data)| (*id, data.clone()))
                .collect();

            let Some(monitor) = hypr_data.monitors.find_by_first(&workspace_data.monitor) else {
                error!(
                    "Workspace {} has invalid monitor {}",
                    wid, workspace_data.monitor
                );
                continue;
            };
            lock.push_back(WorkspacesInit {
                monitor_data: monitor.clone(),
                remove_html: self.remove_html.clone(),
                id: *wid,
                data: workspace_data.clone(),
                scale,
                clients: workspace_clients,
                #[cfg(feature = "live_windows")]
                live_thumbnails: self.live_thumbnails,
                #[cfg(feature = "live_windows")]
                live_thumbnails_icons: self.live_thumbnails_icons,
            });
        }
        drop(lock);

        // Set active workspace
        for (idx, item) in self.items.iter().enumerate() {
            if item.workspace_id == active.workspace {
                self.items.send(idx, WorkspacesInput::SetActive(true));
                break;
            }
        }
    }

    fn populate_clients_only_mode(&mut self, hypr_data: &HyprlandData, scale: f64, active: Active) {
        let mut lock = self.clients_only.guard();
        lock.clear();

        for (id, client) in &hypr_data.clients {
            if !client.enabled {
                continue;
            }
            let Some(monitor) = hypr_data.monitors.find_by_first(&client.monitor) else {
                error!("Client {} has invalid monitor {}", id, client.monitor);
                continue;
            };
            lock.push_back(crate::switch::clients::ClientsInit {
                id: *id,
                scale,
                monitor_data: monitor.clone(),
                data: client.clone(),
                #[cfg(feature = "live_windows")]
                live_thumbnails: self.live_thumbnails,
            });
        }
        drop(lock);

        // Set active client
        if let Some(active_id) = active.client {
            for (idx, item) in self.clients_only.iter().enumerate() {
                if item.id == active_id {
                    self.clients_only
                        .send(idx, crate::switch::clients::ClientsInput::SetActive(true));
                    break;
                }
            }
        }
    }

    fn navigate(&mut self, direction: Direction) {
        let new_active = if self.switch.switch_workspaces {
            find_next_workspace(
                direction,
                true,
                &self.data.hypr_data,
                self.data.active,
                self.general.items_per_row,
            )
        } else {
            find_next_client(
                direction,
                true,
                &self.data.hypr_data,
                self.data.active,
                self.general.items_per_row,
            )
        };

        let old_active = self.data.active;
        self.data.active = new_active;

        if self.switch.switch_workspaces {
            self.update_workspace_active(old_active, new_active);
        } else {
            self.update_clients_only_active(old_active, new_active);
        }
    }

    fn update_workspace_active(&self, old_active: Active, new_active: Active) {
        // Update workspace active state
        if old_active.workspace != new_active.workspace {
            for (idx, item) in self.items.iter().enumerate() {
                if item.workspace_id == old_active.workspace {
                    self.items.send(idx, WorkspacesInput::SetActive(false));
                }
                if item.workspace_id == new_active.workspace {
                    self.items.send(idx, WorkspacesInput::SetActive(true));
                    if let Some(cid) = new_active.client {
                        self.items.send(idx, WorkspacesInput::SetActiveClient(cid));
                    }
                }
            }
        }
    }

    fn update_clients_only_active(&self, old_active: Active, new_active: Active) {
        // Clear old active
        if let Some(old_id) = old_active.client {
            for (idx, item) in self.clients_only.iter().enumerate() {
                if item.id == old_id {
                    self.clients_only
                        .send(idx, crate::switch::clients::ClientsInput::SetActive(false));
                    break;
                }
            }
        }

        // Set new active
        if let Some(new_id) = new_active.client {
            for (idx, item) in self.clients_only.iter().enumerate() {
                if item.id == new_id {
                    self.clients_only
                        .send(idx, crate::switch::clients::ClientsInput::SetActive(true));
                    break;
                }
            }
        }
    }

    fn close_switch(&mut self, do_switch: bool) {
        trace!("Hiding window {:?}", self.window.id());
        self.window.set_visible(false);

        // Clear UI
        {
            let mut lock = self.items.guard();
            lock.clear();
        }
        {
            let mut lock = self.clients_only.guard();
            lock.clear();
        }

        if do_switch {
            if let Some(id) = self.data.active.client {
                debug!(
                    "Switching to client {}",
                    self.data
                        .hypr_data
                        .clients
                        .iter()
                        .find(|(cid, _)| *cid == id)
                        .map_or_else(|| "<Unknown>".to_string(), |(_, c)| c.title.clone())
                );
                // Defer execution to ensure window is hidden first
                glib::idle_add_local(move || {
                    if let Err(e) = switch_client(id) {
                        warn!("Failed to switch to client {id:?}: {e}");
                    }
                    ControlFlow::Break
                });
            } else {
                let id = self.data.active.workspace;
                debug!(
                    "Switching to workspace {}",
                    self.data
                        .hypr_data
                        .workspaces
                        .iter()
                        .find(|(wid, _)| *wid == id)
                        .map_or_else(|| "<Unknown>".to_string(), |(_, w)| w.name.clone())
                );
                glib::idle_add_local(move || {
                    if let Err(e) = switch_workspace(id) {
                        tracing::warn!("Failed to switch to workspace {id:?}: {e}");
                    }
                    ControlFlow::Break
                });
            }
        }
        #[cfg(feature = "live_windows")]
        {
            if let Some(handle) = self.timer_handle.take() {
                handle.remove();
            }
            self.capture_manager = None;
        }
    }

    fn close_item(&self) {
        if self.switch.switch_workspaces {
            self.kill_workspace_clients();
        } else {
            self.kill_active_client();
        }
    }

    fn kill_active_client(&self) {
        if let Some(id) = self.data.active.client
            && let Err(e) = exec_lib::kill::kill_client_blocking(id, KILL_TIMEOUT)
        {
            // TODO: close on killed to let user close window themself
            tracing::warn!("Failed to kill client {id}: {e}");
        }
    }

    fn kill_workspace_clients(&self) {
        let workspace_id = self.data.active.workspace;
        debug!(
            "Killing all clients in workspace {}",
            self.data
                .hypr_data
                .workspaces
                .iter()
                .find(|(wid, _)| *wid == workspace_id)
                .map_or_else(|| workspace_id.to_string(), |(_, w)| w.name.clone())
        );

        let clients_to_kill: Vec<_> = self
            .data
            .hypr_data
            .clients
            .iter()
            .filter(|(_, client)| client.workspace == workspace_id)
            .map(|(id, _)| *id)
            .collect();

        for client_id in clients_to_kill {
            if let Err(e) = exec_lib::kill::kill_client_blocking(client_id, KILL_TIMEOUT) {
                // TODO: close on killed to let user close window themself
                tracing::warn!("Failed to kill client {client_id}: {e}");
            }
        }
    }

    fn reload_switch(&mut self) {
        let (hypr_data, _) = match collect_data(&SortConfig {
            filter_current_monitor: self.switch.filter_by_current_monitor,
            filter_current_workspace: self.switch.filter_by_current_workspace,
            filter_same_class: self.switch.filter_by_same_class,
            sort_recent: true,
            exclude_workspaces: if self.switch.exclude_workspaces.is_empty() {
                None
            } else {
                Some(self.switch.exclude_workspaces.clone())
            },
        }) {
            Ok(data) => data,
            Err(e) => {
                error!("Failed to collect data: {}", e);
                return;
            }
        };

        while match self.data.active {
            Active {
                client: Some(id), ..
            } => hypr_data.clients.find_by_first(&id).is_none(),
            Active { workspace: id, .. } => hypr_data.workspaces.find_by_first(&id).is_none(),
        } {
            self.data.active = if self.switch.switch_workspaces {
                find_next_workspace(
                    Direction::Right,
                    true,
                    &hypr_data,
                    self.data.active,
                    self.general.items_per_row,
                )
            } else {
                find_next_client(
                    Direction::Right,
                    true,
                    &hypr_data,
                    self.data.active,
                    self.general.items_per_row,
                )
            };
        }

        self.data = SwitchData {
            active: self.data.active,
            hypr_data: hypr_data.clone(),
        };

        if self.switch.switch_workspaces {
            self.populate_workspace_mode(&hypr_data, self.general.scale, self.data.active);
        } else {
            self.populate_clients_only_mode(&hypr_data, self.general.scale, self.data.active);
        }
    }

    #[cfg(feature = "live_windows")]
    fn refresh_thumbnails(&mut self, sender: &ComponentSender<Self>) {
        use relm4::adw::gdk::Display;
        let Some(mgr) = &mut self.capture_manager else {
            return;
        };
        let Some(display) = Display::default() else {
            return;
        };
        let mut captures = refresh_captures(mgr, &display, !self.thumbnail_burst);
        if self.thumbnail_burst && mgr.pending_count() == 0 {
            self.thumbnail_burst = false;
            // all initial thumbnails are loaded
            // remove initial thumbnail burst timer
            if let Some(h) = self.timer_handle.take() {
                h.remove();
            }
            // start new slower timer if thumbnail_refresh_ms is set
            if self.thumbnail_refresh_ms != 0 {
                trace!("Switching from thumbnail_burst refresh to slow refresh");
                let sender = sender.clone();
                self.timer_handle = Some(glib::timeout_add_local(
                    Duration::from_millis(self.thumbnail_refresh_ms),
                    move || {
                        if sender
                            .input_sender()
                            .send(SwitchRootInput::RefreshThumbnails)
                            .is_err()
                        {
                            warn!("Failed to send refresh thumbnails");
                            return ControlFlow::Break;
                        }
                        ControlFlow::Continue
                    },
                ));
            } else {
                trace!("All initial thumbnail captures loaded");
            }
        }

        if self.switch.switch_workspaces {
            for (client_id, texture) in captures {
                for (idx, _) in self.items.iter().enumerate() {
                    self.items.send(
                        idx,
                        WorkspacesInput::UpdateClientThumbnail(client_id, texture.clone()),
                    );
                }
            }
        } else {
            for (idx, item) in self.clients_only.iter().enumerate() {
                if let Some(texture) = captures.remove(&item.id) {
                    self.clients_only.send(
                        idx,
                        crate::switch::clients::ClientsInput::UpdateThumbnail(texture),
                    );
                }
            }
        }
    }
}

fn handle_key(
    key: Key,
    state: ModifierType,
    forward: &[Key],
    reverse: &[Key],
    kill_key: Key,
    event_sender: &ComponentSender<SwitchRoot>,
) -> glib::Propagation {
    if key != Key::Escape
        && let Some(direction) = shortcut_direction(key, state, forward, reverse)
    {
        event_sender
            .input_sender()
            .emit(SwitchRootInput::Switch(direction));
        return glib::Propagation::Stop;
    }
    match key {
        Key::Escape => {
            event_sender
                .input_sender()
                .emit(SwitchRootInput::CloseSwitch(false));
            glib::Propagation::Stop
        }
        Key::l | Key::Right => {
            event_sender
                .input_sender()
                .emit(SwitchRootInput::Switch(Direction::Right));
            glib::Propagation::Stop
        }
        Key::h | Key::Left => {
            event_sender
                .input_sender()
                .emit(SwitchRootInput::Switch(Direction::Left));
            glib::Propagation::Stop
        }
        Key::j | Key::Down => {
            event_sender
                .input_sender()
                .emit(SwitchRootInput::Switch(Direction::Down));
            glib::Propagation::Stop
        }
        Key::k | Key::Up => {
            event_sender
                .input_sender()
                .emit(SwitchRootInput::Switch(Direction::Up));
            glib::Propagation::Stop
        }
        k if k == kill_key || k == Key::Delete => {
            event_sender
                .input_sender()
                .emit(SwitchRootInput::CloseCurrentItem);
            glib::Propagation::Stop
        }
        _ => glib::Propagation::Proceed,
    }
}

fn shifted_forward_key(
    key: Key,
    unshifted: Option<Key>,
    state: ModifierType,
    forward: &[Key],
) -> Key {
    if state.contains(ModifierType::SHIFT_MASK)
        && let Some(base) = unshifted
        && let Some(candidate) = forward.iter().find(|candidate| {
            **candidate == base || (**candidate == Key::grave && base == Key::dead_grave)
        })
    {
        *candidate
    } else {
        key
    }
}

fn shortcut_direction(
    key: Key,
    state: ModifierType,
    forward: &[Key],
    reverse: &[Key],
) -> Option<Direction> {
    let shifted_tab = key == Key::ISO_Left_Tab && forward.contains(&Key::Tab);
    if shifted_tab
        || (state.contains(ModifierType::SHIFT_MASK)
            && forward
                .iter()
                .any(|candidate| candidate.to_lower() == key.to_lower()))
    {
        Some(Direction::Left)
    } else if forward.contains(&key) || (key == Key::dead_grave && forward.contains(&Key::grave)) {
        Some(Direction::Right)
    } else if reverse.contains(&key) || (key == Key::dead_grave && reverse.contains(&Key::grave)) {
        Some(Direction::Left)
    } else {
        None
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;

    #[test]
    fn configured_keys_and_shifted_tab_select_the_expected_direction() {
        let forward = [Key::Tab, Key::F6];
        let reverse = [Key::grave, Key::F7];
        assert_eq!(
            shortcut_direction(Key::F6, ModifierType::empty(), &forward, &reverse),
            Some(Direction::Right)
        );
        assert_eq!(
            shortcut_direction(Key::F7, ModifierType::empty(), &forward, &reverse),
            Some(Direction::Left)
        );
        assert_eq!(
            shortcut_direction(Key::F6, ModifierType::SHIFT_MASK, &forward, &reverse),
            Some(Direction::Left)
        );
        assert_eq!(
            shortcut_direction(
                Key::ISO_Left_Tab,
                ModifierType::SHIFT_MASK,
                &forward,
                &reverse
            ),
            Some(Direction::Left)
        );
    }

    #[test]
    fn grave_and_dead_grave_are_not_hardcoded() {
        for key in [Key::grave, Key::dead_grave] {
            assert_eq!(
                shortcut_direction(key, ModifierType::empty(), &[Key::Tab], &[]),
                None
            );
            assert_eq!(
                shortcut_direction(key, ModifierType::empty(), &[Key::Tab], &[Key::grave]),
                Some(Direction::Left)
            );
        }
        assert_eq!(
            shortcut_direction(Key::ISO_Left_Tab, ModifierType::SHIFT_MASK, &[Key::F6], &[]),
            None
        );
        assert_eq!(
            shortcut_direction(Key::dead_grave, ModifierType::empty(), &[Key::grave], &[]),
            Some(Direction::Right)
        );
    }

    #[test]
    fn shifted_letters_use_the_forward_keys_reverse_binding() {
        assert_eq!(
            shortcut_direction(Key::A, ModifierType::SHIFT_MASK, &[Key::a], &[]),
            Some(Direction::Left)
        );
    }

    #[test]
    fn shifted_punctuation_uses_only_configured_forward_keys() {
        let state = ModifierType::SHIFT_MASK;
        for (shifted, base) in [(Key::exclam, Key::_1), (Key::asciitilde, Key::grave)] {
            let normalized = shifted_forward_key(shifted, Some(base), state, &[base]);
            assert_eq!(
                shortcut_direction(normalized, state, &[base], &[]),
                Some(Direction::Left)
            );
            assert_eq!(
                shifted_forward_key(shifted, Some(base), state, &[Key::Tab]),
                shifted
            );
            assert_eq!(
                shifted_forward_key(shifted, Some(base), ModifierType::empty(), &[base]),
                shifted
            );
        }
    }
}

#[derive(Debug)]
pub struct SwitchData {
    pub active: Active,
    pub hypr_data: HyprlandData,
}

impl Default for SwitchData {
    fn default() -> Self {
        Self {
            active: Active {
                client: None,
                workspace: -1,
                monitor: -1,
            },
            hypr_data: HyprlandData::default(),
        }
    }
}
