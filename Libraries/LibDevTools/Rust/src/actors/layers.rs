/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext, weak_callback};
use crate::host::dom::NodePickerEventType;
use crate::host::layers::{LayerId, LayersDescription, LayersOptions, PointPickerEvent, shorten};
use crate::host::{InspectedTab, Subscription};
use crate::json::Object;
use crate::reply::{Reply, Request};

/// More layers than the compositor describes.
const MAXIMUM_LAYER_ID_COUNT: usize = 4096;
/// The overlay names the layers that are selected and the one pointed at.
const MAXIMUM_LAYER_NAME_COUNT: usize = 64;
const MAXIMUM_PICTURE_SIZE: u32 = 1024;

/// The layers of the page, which Firefox has nothing of: only who asks the watcher for this actor hears of it. Nothing
/// is described until the client starts it.
pub struct LayersActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    /// The layers are described for as long as this is there.
    subscription: RefCell<Option<Subscription>>,
    /// As the client knows them.
    description: RefCell<Option<LayersDescription>>,
    picker: RefCell<Option<Subscription>>,
    layer_pointed_at: Cell<Option<LayerId>>,
    is_taking_picture: Cell<bool>,
}

impl LayersActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab) -> Rc<Self> {
        parent.register_child("layers", |context| Self {
            context,
            tab: tab.clone(),
            subscription: RefCell::default(),
            description: RefCell::default(),
            picker: RefCell::default(),
            layer_pointed_at: Cell::default(),
            is_taking_picture: Cell::default(),
        })
    }

    fn start(self: &Rc<Self>) {
        self.stop();
        let subscription = self.tab.listen_for_layers(weak_callback(self, |actor, description| {
            actor.did_update_layers(description);
        }));
        self.subscription.replace(Some(subscription));
    }

    /// Shows the page as it is again.
    fn stop(&self) {
        drop(self.picker.take());
        drop(self.subscription.take());
        self.description.take();
    }

    fn is_started(&self) -> bool {
        self.subscription.borrow().is_some()
    }

    fn knows_layer(&self, id: LayerId) -> bool {
        self.description
            .borrow()
            .as_ref()
            .is_some_and(|description| description.layers.iter().any(|layer| layer.id == id))
    }

    /// Tells the client what is not as it was.
    fn did_update_layers(&self, description: LayersDescription) {
        let old_description = self.description.take();
        let changes = changes_between(old_description.as_ref(), &description);
        self.description.replace(Some(description));
        if let Some(changes) = changes {
            self.context.emit(changes);
        }
    }

    /// The layers named that there are. Nothing if it is not a list of IDs.
    fn layers_named(&self, data: &Object, name: &str) -> Option<Vec<LayerId>> {
        let ids = match data.member(name) {
            None => return Some(Vec::new()),
            Some(ids) => ids.as_array()?,
        };
        if ids.len() > MAXIMUM_LAYER_ID_COUNT {
            return None;
        }
        let ids: Option<Vec<LayerId>> = ids.iter().map(|id| LayerId::from_text(id.as_str()?)).collect();
        let mut ids = ids?;
        ids.retain(|id| self.knows_layer(*id));
        Some(ids)
    }

    /// What the client calls layers, by ID. Nothing if that is not an object of texts.
    fn names_of_layers(&self, data: &Object) -> Option<Vec<(LayerId, String)>> {
        let names = match data.member("names") {
            None => return Some(Vec::new()),
            Some(names) => names.as_object()?,
        };
        if names.len() > MAXIMUM_LAYER_NAME_COUNT {
            return None;
        }
        let names: Option<Vec<_>> = names
            .iter()
            .map(|(id, name)| Some((LayerId::from_text(id)?, shorten(name.as_str()?.to_owned()))))
            .collect();
        let mut names = names?;
        names.retain(|(id, _)| self.knows_layer(*id));
        Some(names)
    }

    /// Nothing if the client does not say what it has to.
    fn options_in(&self, data: &Object) -> Option<LayersOptions> {
        let hovered = match data.member("hovered") {
            None | Some(Value::Null) => None,
            Some(id) => Some(LayerId::from_text(id.as_str()?)?).filter(|id| self.knows_layer(*id)),
        };
        Some(LayersOptions {
            hidden: self.layers_named(data, "hidden")?,
            selected: self.layers_named(data, "selected")?,
            hovered,
            shows_borders: data.bool("showsBorders").unwrap_or(false),
            shows_tiles: data.bool("showsTiles").unwrap_or(false),
            flashes_rastered_tiles: data.bool("flashesRasteredTiles").unwrap_or(false),
            names: self.names_of_layers(data)?,
        })
    }

    fn take_picture(self: &Rc<Self>, layer: &str, maximum_size: u32, reply: Reply) {
        let layer = LayerId::from_text(layer).filter(|layer| self.knows_layer(*layer));
        let Some(layer) = layer.filter(|_| maximum_size != 0) else {
            return reply.send(json!({ "picture": null }));
        };
        if self.is_taking_picture.replace(true) {
            return reply.wrong_state("Another picture is being taken");
        }
        let actor = self.clone();
        let reply = reply.with(|picture| json!({ "picture": picture }));
        self.tab
            .take_picture_of_layer(layer, maximum_size.min(MAXIMUM_PICTURE_SIZE), move |picture| {
                actor.is_taking_picture.set(false);
                reply(picture);
            });
    }

    fn start_picker(self: &Rc<Self>) {
        self.layer_pointed_at.take();
        drop(self.picker.take());
        let picker = self.tab.start_point_picker(weak_callback(self, |actor, event| {
            actor.did_use_picker(event);
        }));
        self.picker.replace(Some(picker));
    }

    fn did_use_picker(&self, event: PointPickerEvent) {
        let layer = event
            .position
            .and_then(|position| self.description.borrow().as_ref()?.layer_at(position));
        let event = match event.event_type {
            NodePickerEventType::Hovered => {
                if self.layer_pointed_at.replace(layer) == layer {
                    return;
                }
                "hovered"
            }
            NodePickerEventType::Picked | NodePickerEventType::Previewed if layer.is_none() => return,
            NodePickerEventType::Picked => {
                // NB: The host is calling the callback that the subscription holds.
                let picker = self.picker.take();
                self.context.defer(move || drop(picker));
                "picked"
            }
            NodePickerEventType::Previewed => "previewed",
            NodePickerEventType::Canceled => {
                let picker = self.picker.take();
                self.context.defer(move || drop(picker));
                "canceled"
            }
        };
        self.context
            .emit(json!({ "type": "layerPicker", "event": event, "layer": layer }));
    }
}

/// The packet that makes the one description the other, if they differ. It has the whole of each layer that changed.
fn changes_between(old: Option<&LayersDescription>, new: &LayersDescription) -> Option<Value> {
    if old == Some(new) {
        return None;
    }
    let old_layers: HashMap<LayerId, _> = old
        .into_iter()
        .flat_map(|old| &old.layers)
        .map(|layer| (layer.id, layer))
        .collect();
    let changed_layers: Vec<_> = new
        .layers
        .iter()
        .filter(|layer| old_layers.get(&layer.id) != Some(layer))
        .collect();
    let mut changes = json!({
        "type": "layersChanged",
        "layers": changed_layers,
        "whyOneLayer": new.why_one_layer,
        "unlistedLayerCount": new.unlisted_layer_count,
        "viewport": new.viewport,
        "devicePixelsPerCssPixel": new.device_pixels_per_css_pixel,
        "rasterCounts": new.raster_counts,
        "rasteringFrames": new.rastering_frames,
    });
    let order = |description: &LayersDescription| description.layers.iter().map(|layer| layer.id).collect::<Vec<_>>();
    let new_order = order(new);
    if old.map(order).as_ref() != Some(&new_order) {
        changes["order"] = json!(new_order);
    }
    if old.map(|old| &old.groups) != Some(&new.groups) {
        changes["groups"] = json!(new.groups);
    }
    if old.map(|old| &old.causes) != Some(&new.causes) {
        changes["causes"] = json!(new.causes);
    }
    Some(changes)
}

impl Actor for LayersActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "start" => {
                reply.done();
                self.start();
            }
            "stop" => {
                self.stop();
                reply.done();
            }
            _ if !self.is_started() => match kind.as_str() {
                "setOptions" | "resetRasterCounts" | "getPicture" | "startPicker" | "stopPicker" => {
                    reply.wrong_state("The layers are not described");
                }
                _ => reply.unrecognized(&kind),
            },
            "setOptions" => match self.options_in(&data) {
                Some(options) => {
                    self.tab.set_layers_options(&options);
                    reply.done();
                }
                None => reply.wrong_state("These are not options"),
            },
            "resetRasterCounts" => {
                self.tab.reset_layer_raster_counts();
                reply.done();
            }
            "getPicture" => {
                let Some(layer) = reply.required::<&str>(&data, "layer") else {
                    return;
                };
                let Some(maximum_size) = reply.required::<u32>(&data, "maximumSize") else {
                    return;
                };
                self.take_picture(layer, maximum_size, reply);
            }
            "startPicker" => {
                self.start_picker();
                reply.done();
            }
            "stopPicker" => {
                drop(self.picker.take());
                reply.done();
            }
            _ => reply.unrecognized(&kind),
        }
    }

    fn closed(&self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::layers::LONGEST_TEXT;
    use crate::host::layers::test_support::{description, layer};
    use crate::host::{HostCall, HostRequest, HostTopic};
    use crate::reply::error;
    use crate::scope::Scope;
    use serde_json::Map;

    struct Fixture {
        bench: TestBench,
        client: TestClient,
        layers: String,
    }

    impl Fixture {
        fn new() -> Self {
            let bench = TestBench::new();
            bench.host.add_tab(TAB, "https://example.com/");
            let client = bench.open(Scope::OneTab(TAB));
            let watcher = client.watcher_actor(TAB);
            let reply = client.request(json!({ "to": watcher, "type": "getLayersActor" }));
            let layers = reply["layers"].as_str().unwrap().to_owned();
            Self { bench, client, layers }
        }

        fn started_with(ids: &[u64]) -> Self {
            let fixture = Self::new();
            fixture.request(json!({ "type": "start" }));
            fixture.describe(ids, 10);
            fixture.client.take_packets();
            fixture.bench.host.take_calls();
            fixture
        }

        fn request(&self, mut request: Value) -> Value {
            request["to"] = json!(self.layers);
            self.client.request(request)
        }

        fn describe(&self, ids: &[u64], width: i32) {
            let layers: Vec<_> = ids
                .iter()
                .map(|id| layer(*id, json!({ "x": 0, "y": 0, "width": width, "height": 10 })))
                .collect();
            self.bench
                .event(HostTopic::CompositorLayers, &description(&layers), &[]);
        }
    }

    #[test]
    fn nothing_is_described_until_the_client_asks() {
        let fixture = Fixture::new();
        assert!(!fixture.bench.host.is_subscribed(HostTopic::CompositorLayers));
        for kind in ["setOptions", "resetRasterCounts", "getPicture", "startPicker"] {
            assert_eq!(fixture.request(json!({ "type": kind }))["error"], error::WRONG_STATE);
        }
        fixture.request(json!({ "type": "start" }));
        assert!(fixture.bench.host.is_subscribed(HostTopic::CompositorLayers));
        fixture.request(json!({ "type": "startPicker" }));
        assert!(fixture.bench.host.is_subscribed(HostTopic::PointPicker));
        fixture.request(json!({ "type": "stop" }));
        assert!(!fixture.bench.host.is_subscribed(HostTopic::CompositorLayers));
        assert!(!fixture.bench.host.is_subscribed(HostTopic::PointPicker));

        fixture.request(json!({ "type": "start" }));
        fixture.client.close();
        assert!(!fixture.bench.host.is_subscribed(HostTopic::CompositorLayers));
    }

    #[test]
    fn only_what_changed_is_sent() {
        let fixture = Fixture::new();
        fixture.request(json!({ "type": "start" }));
        fixture.describe(&[1, 2], 10);
        fixture.describe(&[1, 2], 10);
        let packets = fixture.client.take_packets();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0]["order"], json!(["1", "2"]));
        assert_eq!(packets[0]["layers"].as_array().unwrap().len(), 2);

        fixture.describe(&[2, 1, 3], 10);
        let packets = fixture.client.take_packets();
        assert_eq!(packets[0]["order"], json!(["2", "1", "3"]));
        assert_eq!(packets[0]["layers"].as_array().unwrap().len(), 1);
        assert!(packets[0].get("groups").is_none());

        fixture.describe(&[2, 1, 3], 11);
        let packets = fixture.client.take_packets();
        assert!(packets[0].get("order").is_none());
        assert_eq!(packets[0]["layers"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn options_name_only_layers_that_there_are() {
        let fixture = Fixture::started_with(&[1, u64::MAX]);
        let options = json!({
            "type": "setOptions", "hidden": ["18446744073709551615", "7"], "selected": ["1"], "hovered": "9",
            "showsTiles": true, "showsBorders": "yes", "names": { "1": "Page", "7": "Gone" },
        });
        assert!(fixture.request(options).get("error").is_none());
        assert_eq!(
            fixture.bench.host.take_calls(),
            [(
                HostCall::SetCompositorLayersOptions,
                TAB,
                json!({
                    "hidden": [u64::MAX], "selected": [1], "hovered": null, "showsBorders": false,
                    "showsTiles": true, "flashesRasteredTiles": false,
                    "names": [{ "layerId": 1, "name": "Page" }],
                })
            )]
        );
        let too_many = vec!["1"; MAXIMUM_LAYER_ID_COUNT + 1];
        for hidden in [json!("1"), json!([1]), json!(["x"]), json!([null]), json!(too_many)] {
            let reply = fixture.request(json!({ "type": "setOptions", "hidden": hidden }));
            assert_eq!(reply["error"], error::WRONG_STATE);
        }
        let too_many: Map<_, _> = (0..=MAXIMUM_LAYER_NAME_COUNT)
            .map(|id| (id.to_string(), json!("")))
            .collect();
        for names in [json!([]), json!({ "1": 1 }), json!({ "x": "" }), json!(too_many)] {
            let reply = fixture.request(json!({ "type": "setOptions", "names": names }));
            assert_eq!(reply["error"], error::WRONG_STATE);
        }
        assert!(fixture.bench.host.take_calls().is_empty());
    }

    #[test]
    fn names_of_layers_are_cut_to_what_the_compositor_takes() {
        let fixture = Fixture::started_with(&[1]);
        // Each has more bytes than characters.
        for character in ["\u{e9}", "\u{2026}", "\u{1f41e}"] {
            for count in [257, LONGEST_TEXT] {
                let options = json!({ "type": "setOptions", "names": { "1": character.repeat(count) } });
                assert!(fixture.request(options).get("error").is_none());
                let (_, _, options) = fixture.bench.host.take_calls().pop().unwrap();
                assert!(options["names"][0]["name"].as_str().unwrap().len() <= LONGEST_TEXT);
            }
        }
    }

    #[test]
    fn what_a_page_says_of_owners_is_cut() {
        let fixture = Fixture::new();
        fixture.request(json!({ "type": "start" }));
        let huge = "\u{1f41e}".repeat(1 << 18);
        let node = |kind: &str, id: u64, dom_node_id: i64| {
            json!({ "kind": kind, "id": id, "owner": {
                "description": huge, "element": format!("<b>{huge}"), "domNodeId": dom_node_id,
            } })
        };
        let mut layer = layer(1, json!({ "x": 0, "y": 0, "width": 1, "height": 1 }));
        layer["nodes"] = json!([node("spatial", u64::MAX, i64::MAX), node("video", 0, i64::MIN)]);
        fixture
            .bench
            .event(HostTopic::CompositorLayers, &description(&[layer.clone()]), &[]);
        let packets = fixture.client.take_packets();
        let nodes = &packets[0]["layers"][0]["nodes"];
        for (index, dom_node_id) in [i64::MAX, i64::MIN].into_iter().enumerate() {
            let owner = &nodes[index]["owner"];
            assert_eq!(owner["domNodeId"], dom_node_id);
            for text in ["element", "description"] {
                let text = owner[text].as_str().unwrap();
                assert!(text.len() <= LONGEST_TEXT && text.ends_with("\u{1f41e}\u{2026}"));
            }
        }

        // A kind that there is not ends up nowhere.
        layer["nodes"][0]["kind"] = json!("window");
        fixture
            .bench
            .event(HostTopic::CompositorLayers, &description(&[layer]), &[]);
        assert!(fixture.client.take_packets().is_empty());
    }

    #[test]
    fn pictures_are_of_known_layers_and_limited() {
        let fixture = Fixture::started_with(&[1]);
        let get = |layer: &str, maximum_size: u32| {
            fixture.request(json!({ "type": "getPicture", "layer": layer, "maximumSize": maximum_size }))
        };
        assert_eq!(get("2", 100)["picture"], Value::Null);
        assert_eq!(get("1", 0)["picture"], Value::Null);
        assert!(fixture.bench.host.take_requests().is_empty());

        let picture = json!({
            "rect": { "x": 0, "y": 0, "width": 10, "height": 10 }, "size": { "width": 10, "height": 10 },
            "png": "iVBORw0KGgo=",
        });
        let request = HostRequest::TakeCompositorLayerPicture;
        fixture.bench.host.set_answer(request, Ok(picture.clone()));
        assert_eq!(get("1", u32::MAX)["picture"], picture);
        assert_eq!(
            fixture.bench.host.take_requests(),
            [(
                request,
                TAB,
                json!({ "layerId": 1, "maximumSize": MAXIMUM_PICTURE_SIZE })
            )]
        );
        assert_eq!(get("1", 9)["error"], error::UNKNOWN_ERROR);
    }

    #[test]
    fn a_picked_layer_ends_the_picker() {
        let fixture = Fixture::started_with(&[1]);
        fixture.request(json!({ "type": "startPicker" }));
        let point = |event: &str, x: i32| {
            let event = json!({ "type": event, "position": { "x": x, "y": 0 } });
            fixture.bench.event(HostTopic::PointPicker, &event, &[]);
        };
        point("hovered", 3);
        point("hovered", 4);
        point("picked", 99);
        point("hovered", 99);
        point("picked", 3);
        let packets: Vec<_> = fixture
            .client
            .take_packets()
            .into_iter()
            .map(|packet| (packet["event"].clone(), packet["layer"].clone()))
            .collect();
        assert_eq!(
            packets,
            [
                (json!("hovered"), json!("1")),
                (json!("hovered"), Value::Null),
                (json!("picked"), json!("1"))
            ]
        );
        fixture.bench.pump();
        assert!(!fixture.bench.host.is_subscribed(HostTopic::PointPicker));
    }
}
