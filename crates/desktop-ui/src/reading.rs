//! What a screen reader finds, and in which order (docs/ACCESSIBILITY.md, task T590). egui puts everything into its
//! accessibility tree in the order in which it was drawn. That is not always the order in which it is read: the box for a
//! message is drawn before the messages, because they get the room that is left. And what lies behind an open dialog is
//! in the tree although nobody can use it.
//!
//! Owns: [`Reading`], which puts both right once a frame is drawn, before the system gets the tree, and which says what is
//! not written anywhere, or only where nobody listens ([`say`], task T592). The keyboard's order is egui's own and stays.

use std::collections::{HashMap, HashSet};

use egui::accesskit::{Live, Node, NodeId, Rect, Role, TreeUpdate};
use egui::{Context, FullOutput, Id, Ui, ViewportId};

/// See the module.
#[derive(Default)]
struct Reading {
    /// What is read after everything else in the same place, in this order: the window, the place, and something in it.
    /// A second window is drawn while the first one is.
    last: Vec<(ViewportId, NodeId, NodeId)>,
    /// The same for the window that was just drawn. When its tree is there, egui is back at the one around it.
    drawn: Vec<(NodeId, NodeId)>,
    /// Where that window's layers are, dialogs among them.
    areas: HashMap<NodeId, egui::Rect>,
    /// What was said last, in which window and when, and how often something was.
    said: Option<(ViewportId, f64, String)>,
    times: u64,
    /// `said`, for the window that was just drawn.
    saying: Option<String>,
}

/// So long what was said can be read again, in seconds.
const SAID_STAYS: f64 = 10.0;

/// Prepare this window for [`read_last`]. For every frame; only the first one does something.
pub(crate) fn install(ctx: &Context) {
    if ctx.plugin_opt::<Reading>().is_none() {
        ctx.add_plugin(Reading::default());
    }
}

/// From within a panel: read it after everything else in the `Ui` with the id `place`, which it was shown in.
pub(crate) fn read_last(ui: &Ui, place: Id) {
    if let Some(reading) = ui.ctx().plugin_opt::<Reading>() {
        reading.lock().last.push((ui.ctx().viewport_id(), place.accesskit_id(), ui.unique_id().accesskit_id()));
    }
}

/// Have a screen reader say `text`, without showing it: for what others see.
pub(crate) fn say(ctx: &Context, text: String) {
    let now = ctx.input(|input| input.time);
    if let Some(reading) = ctx.plugin_opt::<Reading>() {
        let mut reading = reading.lock();
        reading.times += 1;
        reading.said = Some((ctx.viewport_id(), now, text));
    }
}

impl egui::Plugin for Reading {
    fn debug_name(&self) -> &'static str {
        "crewcraft-reading"
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        let here = ui.ctx().viewport_id();
        self.drawn = self.last.extract_if(.., |(window, ..)| *window == here).map(|(_, place, within)| (place, within)).collect();
        let now = ui.input(|input| input.time);
        let said = self.said.as_ref().filter(|(window, at, _)| *window == here && now - at < SAID_STAYS);
        self.saying = said.map(|(.., text)| text.clone());
        self.areas = ui.memory(|memory| {
            let layers = memory.areas().visible_layer_ids().into_iter();
            layers.filter_map(|layer| Some((layer.id.accesskit_id(), memory.area_rect(layer.id)?))).collect()
        });
    }

    fn output_hook(&mut self, _ctx: &Context, output: &mut FullOutput) {
        let Some(update) = &mut output.platform_output.accesskit_update else { return };
        move_last(&mut update.nodes, &self.drawn);
        if let Some(text) = self.saying.take() {
            add_said(update, self.times, text);
        }
        only_dialog(update, &self.areas);
    }
}

/// A new node each time, so that the same words are said again.
fn add_said(update: &mut TreeUpdate, times: u64, text: String) {
    let id = Id::unique(("crewcraft-said", times)).accesskit_id();
    let root = update.tree.as_ref().map(|tree| tree.root);
    let Some((_, window)) = update.nodes.iter_mut().find(|(id, _)| Some(*id) == root) else { return };
    window.push_child(id);
    let mut node = Node::new(Role::Label);
    node.set_value(text);
    node.set_live(Live::Polite);
    node.set_bounds(Rect::new(0.0, 0.0, 1.0, 1.0));
    update.nodes.push((id, node));
}

fn move_last(nodes: &mut [(NodeId, Node)], last: &[(NodeId, NodeId)]) {
    let parents: HashMap<NodeId, NodeId> = nodes.iter().flat_map(|(id, node)| node.children().iter().map(|child| (*child, *id))).collect();
    for (place, within) in last {
        let mut panel = *within;
        while let Some(parent) = parents.get(&panel).filter(|parent| *parent != place) {
            panel = *parent;
        }
        if let Some((_, node)) = nodes.iter_mut().find(|(id, node)| id == place && node.children().contains(&panel)) {
            let mut children: Vec<_> = node.children().iter().copied().filter(|child| *child != panel).collect();
            children.push(panel);
            node.set_children(children);
        }
    }
}

/// Take what is not in the dialog on top out of a screen reader's sight, but for what is announced by itself.
fn only_dialog(update: &mut TreeUpdate, areas: &HashMap<NodeId, egui::Rect>) {
    let Some(root) = update.tree.as_ref().map(|tree| tree.root) else { return };
    let places: HashMap<NodeId, usize> = update.nodes.iter().enumerate().map(|(at, (id, _))| (*id, at)).collect();
    let nodes = &mut update.nodes;
    // From the top down, so that everything comes after what it is in.
    let (mut order, mut at) = (vec![root], 0);
    while let Some(id) = order.get(at) {
        at += 1;
        let children = places.get(id).and_then(|place| nodes.get(*place)).map(|(_, node)| node.children().to_vec());
        order.extend(children.unwrap_or_default());
    }
    let role = |id: &NodeId, nodes: &[(NodeId, Node)]| places.get(id).and_then(|place| nodes.get(*place)).map(|(_, node)| node.role());
    // The one that was drawn last is on top.
    let Some(dialog) = order.iter().rfind(|id| role(id, nodes) == Some(Role::Dialog)).copied() else { return };
    // What the dialog is in, and what something that is announced is in, stays.
    let mut stays = HashSet::from([dialog]);
    for id in order.iter().rev() {
        let Some((_, node)) = places.get(id).and_then(|place| nodes.get(*place)) else { continue };
        if node.live().is_some_and(|live| live != Live::Off) || node.children().iter().any(|child| stays.contains(child)) {
            stays.insert(*id);
        }
    }
    let (mut within, mut heading) = (HashSet::from([dialog]), None);
    for id in &order {
        let Some((_, node)) = places.get(id).and_then(|place| nodes.get_mut(*place)) else { continue };
        if within.contains(id) {
            within.extend(node.children());
            if node.role() == Role::Label {
                heading = heading.or(Some(*id));
            }
        } else if !stays.contains(id) {
            node.set_hidden();
        }
    }
    if let Some((_, node)) = places.get(&dialog).and_then(|place| nodes.get_mut(*place)) {
        node.set_modal();
        node.set_labelled_by(heading.into_iter().collect::<Vec<_>>());
        if let Some(area) = areas.get(&dialog) {
            node.set_bounds(Rect::new(area.min.x.into(), area.min.y.into(), area.max.x.into(), area.max.y.into()));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use egui::{CentralPanel, Panel, RawInput, ViewportBuilder};

    /// The box for a message, then the messages, as the chat draws them; `between` is done in between.
    fn chat(ui: &mut Ui, between: impl FnOnce(&Context)) {
        let place = ui.unique_id();
        Panel::bottom("box").show(ui, |ui| {
            read_last(ui, place);
            ui.button("Send")
        });
        between(ui.ctx());
        CentralPanel::default().show(ui, |ui| ui.button("A message"));
    }

    fn read(output: &FullOutput) -> Vec<String> {
        let update = output.platform_output.accesskit_update.as_ref().unwrap();
        let nodes: HashMap<_, _> = update.nodes.iter().map(|(id, node)| (*id, node)).collect();
        let (mut left, mut found) = (vec![update.tree.as_ref().unwrap().root], Vec::new());
        while let Some(node) = left.pop().and_then(|id| nodes.get(&id)) {
            if node.is_hidden() {
                continue;
            }
            found.extend(node.label().filter(|_| node.role() == Role::Button).map(str::to_owned));
            left.extend(node.children().iter().rev());
        }
        found
    }

    /// The call in a window of its own is drawn in the middle of the first window's frame.
    #[test]
    fn a_second_window_leaves_the_first_ones_order() {
        thread_local!(static SECOND: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) });
        Context::set_immediate_viewport_renderer(|ctx, mut second| {
            let id = second.ids.this;
            let input = RawInput { viewport_id: id, viewports: [(id, egui::ViewportInfo::default())].into_iter().collect(), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| (second.viewport_ui_cb)(ui));
            output.textures_delta.clear();
            SECOND.set(read(&output));
        });
        let ctx = Context::default();
        ctx.set_embed_viewports(false);
        ctx.enable_accesskit();
        install(&ctx);
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            chat(ui, |ctx| ctx.show_viewport_immediate(ViewportId::from_hash_of("call"), ViewportBuilder::default(), |ui, _| chat(ui, |_| ())));
        });
        output.textures_delta.clear();
        for order in [read(&output), SECOND.take()] {
            assert_eq!(order, ["A message", "Send"]);
        }
    }

    #[test]
    fn of_two_dialogs_only_the_one_on_top_is_read() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        install(&ctx);
        let frame = || {
            let mut output = ctx.run_ui(RawInput::default(), |ui| {
                chat(ui, |_| ());
                for name in ["Report", "Leave without sending?"] {
                    egui::Modal::new(Id::unique(name)).show(ui.ctx(), |ui| ui.button(name));
                }
            });
            output.textures_delta.clear();
            read(&output)
        };
        // A dialog is measured before it shows.
        frame();
        assert_eq!(frame(), ["Leave without sending?"]);
    }
}
