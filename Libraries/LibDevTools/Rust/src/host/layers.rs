/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The layers that the compositor draws the page of a tab from.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::json;

use super::dom::NodePickerEventType;
use super::{HostCall, HostRequest, HostTopic, InspectedTab, NodeId, Subscription};

/// In bytes of UTF-8. What a page calls its elements, and the client its layers, can have any length, and the browser
/// sends no longer name of a layer to the compositor.
pub const LONGEST_TEXT: usize = 1024;

/// Names a layer for as long as the compositor keeps it. The browser writes it as a number, and the client as text, as
/// JavaScript has no numbers that large.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
pub struct LayerId(pub u64);

impl LayerId {
    /// Reads the text that the client has for a layer.
    pub fn from_text(text: &str) -> Option<Self> {
        let id = Self(text.parse().ok()?);
        (id.0.to_string() == text).then_some(id)
    }
}

impl Serialize for LayerId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    fn contains(self, point: Point) -> bool {
        let is_within = |position: i32, start: i32, length: i32| {
            (0..i64::from(length)).contains(&(i64::from(position) - i64::from(start)))
        };
        is_within(point.x, self.x, self.width) && is_within(point.y, self.y, self.height)
    }

    fn area(self) -> i64 {
        i64::from(self.width) * i64::from(self.height)
    }
}

/// The element whose box owns something that a layer comes from. All of it is what the page says.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Owner {
    #[serde(deserialize_with = "shortened")]
    pub description: String,
    #[serde(deserialize_with = "shortened")]
    pub element: String,
    pub dom_node_id: Option<NodeId>,
}

fn shortened<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(shorten(String::deserialize(deserializer)?))
}

/// Cuts off what is longer than a name can be.
pub fn shorten(mut text: String) -> String {
    const ELLIPSIS: char = '\u{2026}';
    if text.len() > LONGEST_TEXT {
        text.truncate(text.floor_char_boundary(LONGEST_TEXT - ELLIPSIS.len_utf8()));
        text.push(ELLIPSIS);
    }
    text
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayerNodeKind {
    Spatial,
    Effect,
    Canvas,
    Video,
    NestedContext,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerNode {
    pub kind: LayerNodeKind,
    pub id: u64,
    pub owner: Owner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayerKind {
    Painted,
    Canvas,
    Video,
    Image,
    NestedContext,
    Caret,
    ScrollBar,
}

/// What a layer moves with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayerAnchor {
    Viewport,
    Document,
    Scroller,
    StickyBox,
    AnimatedTransform,
    Plane,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayerPresenter {
    Frame,
    WindowServer,
    PrecompositedEffect,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundedClip {
    pub rect: Rect,
    /// The horizontal and then the vertical radius of each corner, clockwise from the top left.
    pub corner_radii: Vec<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerTile {
    pub column: i32,
    pub row: i32,
    pub rect: Rect,
    pub is_one_color: bool,
    pub raster_count: u32,
    /// By its position among the causes.
    pub last_raster_cause: Option<u8>,
}

/// An effect that the compositor applies to layers as a whole.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectGroup {
    pub id: LayerId,
    /// The position of the group around it, which comes before it.
    pub parent: Option<u32>,
    pub opacity: f64,
    pub blend_mode: String,
    pub has_filter: bool,
    pub has_backdrop_filter: bool,
    pub has_mask: bool,
    pub is_isolated: bool,
    pub is_animated: bool,
    pub is_precomposited: bool,
    pub clip: Option<Rect>,
    pub rounded_clips: Vec<RoundedClip>,
    pub owner: Owner,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layer {
    pub id: LayerId,
    pub kind: LayerKind,
    pub name: String,
    pub raster_space: String,
    /// 0xrrggbb.
    pub color: u32,
    pub hidden: bool,
    pub nodes: Vec<LayerNode>,
    /// The position of the innermost effect group around the layer.
    pub effect_group: Option<u32>,
    pub anchor: LayerAnchor,
    /// The spatial node of the anchor, if that is a box of the page.
    pub anchor_node: Option<u64>,
    pub presenter: LayerPresenter,
    pub why_not_window_server: Option<String>,
    pub is_base: bool,
    pub is_animated: bool,
    /// What the layer can draw, and what of it the layer holds or shows now, in its own pixels.
    pub reach: Rect,
    pub bounds: Rect,
    /// From the pixels of the layer to the device pixels of the viewport, column by column.
    pub matrix: Vec<f64>,
    /// In the device pixels of the viewport, as the clips are.
    pub visible_rect: Rect,
    pub clip: Option<Rect>,
    pub rounded_clips: Vec<RoundedClip>,
    pub tile_count: u32,
    pub one_color_tile_count: u32,
    pub memory: Option<u64>,
    /// In the order of the causes.
    pub raster_counts: Vec<u64>,
    /// Only of a layer that is selected.
    pub tiles: Vec<LayerTile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RasterCause {
    pub name: String,
    /// 0xrrggbb.
    pub color: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayersDescription {
    /// From the lowest up.
    pub layers: Vec<Layer>,
    pub groups: Vec<EffectGroup>,
    pub causes: Vec<RasterCause>,
    pub why_one_layer: Option<String>,
    pub unlisted_layer_count: u32,
    pub viewport: Size,
    pub device_pixels_per_css_pixel: f64,
    pub raster_counts: Vec<u64>,
    pub rastering_frames: u64,
}

impl LayersDescription {
    /// The smallest layer shown at the point, and the topmost of those as small: a layer that covers the whole viewport
    /// and shows nothing there would hide all others otherwise.
    pub fn layer_at(&self, point: Point) -> Option<LayerId> {
        self.layers
            .iter()
            .rev()
            .filter(|layer| !layer.hidden && layer.visible_rect.contains(point))
            .min_by_key(|layer| layer.visible_rect.area())
            .map(|layer| layer.id)
    }
}

/// What the overlay over the page shows, and which layers the page goes without.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayersOptions {
    pub hidden: Vec<LayerId>,
    /// The tiles of these are described.
    pub selected: Vec<LayerId>,
    pub hovered: Option<LayerId>,
    pub shows_borders: bool,
    pub shows_tiles: bool,
    pub flashes_rastered_tiles: bool,
    /// What the overlay calls the layers that it names.
    pub names: Vec<(LayerId, String)>,
}

/// What a layer holds, scaled down.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PictureOfLayer {
    /// The part of the layer that the picture shows, in the pixels of the layer.
    pub rect: Rect,
    pub size: Size,
    /// In Base64.
    pub png: String,
}

impl PictureOfLayer {
    fn is_valid(&self, maximum_size: u32) -> bool {
        // What the signature of a PNG starts with in Base64.
        const PNG_SIGNATURE: &str = "iVBORw0KGg";
        let is_valid_length =
            |length: i32| u32::try_from(length).is_ok_and(|length| (1..=maximum_size).contains(&length));
        is_valid_length(self.size.width)
            && is_valid_length(self.size.height)
            && self.png.starts_with(PNG_SIGNATURE)
            && self
                .png
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
    }
}

/// Where the user points in the page with the point picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct PointPickerEvent {
    #[serde(rename = "type")]
    pub event_type: NodePickerEventType,
    /// In the device pixels of the viewport, or nothing where the pointer left it.
    pub position: Option<Point>,
}

impl InspectedTab {
    /// Lets the compositor describe its layers, until the subscription is dropped, which also takes the options back.
    pub fn listen_for_layers(&self, on_layers: impl Fn(LayersDescription) + 'static) -> Subscription {
        self.subscribe(HostTopic::CompositorLayers, &json!({}), on_layers)
    }

    pub fn set_layers_options(&self, options: &LayersOptions) {
        let numbers = |ids: &[LayerId]| ids.iter().map(|id| id.0).collect::<Vec<_>>();
        let names: Vec<_> = options
            .names
            .iter()
            .map(|(id, name)| json!({ "layerId": id.0, "name": name }))
            .collect();
        self.tell(
            HostCall::SetCompositorLayersOptions,
            &json!({
                "hidden": numbers(&options.hidden),
                "selected": numbers(&options.selected),
                "hovered": options.hovered.map(|id| id.0),
                "showsBorders": options.shows_borders,
                "showsTiles": options.shows_tiles,
                "flashesRasteredTiles": options.flashes_rastered_tiles,
                "names": names,
            }),
        );
    }

    pub fn reset_layer_raster_counts(&self) {
        self.tell(HostCall::ResetCompositorLayerRasterCounts, &json!({}));
    }

    /// Takes a picture of what the layer holds, whose sides are at most `maximum_size` long. There is none of a layer
    /// that is gone, or that holds nothing.
    pub fn take_picture_of_layer(
        &self,
        layer: LayerId,
        maximum_size: u32,
        on_picture: impl FnOnce(Result<Option<PictureOfLayer>, String>) + 'static,
    ) {
        self.request(
            HostRequest::TakeCompositorLayerPicture,
            &json!({ "layerId": layer.0, "maximumSize": maximum_size }),
            move |picture: Result<Option<PictureOfLayer>, String>| {
                on_picture(picture.and_then(|picture| {
                    if picture.as_ref().is_some_and(|picture| !picture.is_valid(maximum_size)) {
                        return Err("The picture cannot be shown".to_owned());
                    }
                    Ok(picture)
                }));
            },
        );
    }

    /// Lets the user point at something in the page, until the subscription is dropped.
    pub fn start_point_picker(&self, on_event: impl Fn(PointPickerEvent) + 'static) -> Subscription {
        self.subscribe(HostTopic::PointPicker, &json!({}), on_event)
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use serde_json::{Value, json};

    pub fn layer(id: u64, visible_rect: Value) -> Value {
        json!({
            "id": id, "kind": "painted", "name": "content", "rasterSpace": "", "color": 0xff_0000, "hidden": false,
            "nodes": [], "effectGroup": null, "anchor": "viewport", "anchorNode": null, "presenter": "frame",
            "whyNotWindowServer": null, "isBase": false, "isAnimated": false, "reach": visible_rect,
            "bounds": visible_rect, "matrix": [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1],
            "visibleRect": visible_rect, "clip": null, "roundedClips": [], "tileCount": 0, "oneColorTileCount": 0,
            "memory": null, "rasterCounts": [], "tiles": [],
        })
    }

    pub fn description(layers: &[Value]) -> Value {
        json!({
            "layers": layers, "groups": [], "causes": [], "whyOneLayer": null, "unlistedLayerCount": 0,
            "viewport": { "width": 100, "height": 100 }, "rasterCounts": [], "rasteringFrames": 0,
            "devicePixelsPerCssPixel": 2.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_ids_are_text_for_the_client() {
        assert_eq!(json!(LayerId(u64::MAX)), json!("18446744073709551615"));
        assert_eq!(LayerId::from_text("18446744073709551615"), Some(LayerId(u64::MAX)));
        for text in ["", "-1", "+1", "01", "1.0", " 1", "18446744073709551616", "x"] {
            assert_eq!(LayerId::from_text(text), None, "{text}");
        }
    }

    #[test]
    fn text_from_the_page_is_shortened() {
        let owner: Owner = serde_json::from_value(json!({
            "description": "\u{e9}".repeat(10_000), "element": "div", "domNodeId": 3,
        }))
        .unwrap();
        assert_eq!(owner.description, format!("{}\u{2026}", "\u{e9}".repeat(510)));
        assert_eq!(owner.element, "div");
    }

    #[test]
    fn the_smallest_layer_at_a_point_is_picked() {
        let rect = |x, y, width, height| json!({ "x": x, "y": y, "width": width, "height": height });
        let mut hidden = test_support::layer(5, rect(10, 10, 1, 1));
        hidden["hidden"] = json!(true);
        let description: LayersDescription = serde_json::from_value(test_support::description(&[
            test_support::layer(1, rect(0, 0, 100, 100)),
            test_support::layer(2, rect(10, 10, 20, 20)),
            test_support::layer(3, rect(10, 10, 20, 20)),
            test_support::layer(4, rect(0, 0, 100, 100)),
            hidden,
            test_support::layer(6, rect(i32::MIN, i32::MIN, i32::MAX, i32::MAX)),
        ]))
        .unwrap();
        assert_eq!(description.layer_at(Point { x: 10, y: 10 }), Some(LayerId(3)));
        assert_eq!(description.layer_at(Point { x: 30, y: 10 }), Some(LayerId(4)));
        assert_eq!(description.layer_at(Point { x: 100, y: 10 }), None);
        assert_eq!(
            description.layer_at(Point {
                x: i32::MAX,
                y: i32::MAX
            }),
            None
        );
    }

    #[test]
    fn a_picture_is_a_png_of_the_size_asked_for() {
        let picture = |width, height, png: &str| PictureOfLayer {
            rect: Rect::default(),
            size: Size { width, height },
            png: png.to_owned(),
        };
        let png = "iVBORw0KGgoAAAANSUhEUg==";
        assert!(picture(16, 1, png).is_valid(16));
        assert!(!picture(17, 1, png).is_valid(16));
        assert!(!picture(0, 1, png).is_valid(16));
        assert!(!picture(-1, 1, png).is_valid(16));
        assert!(!picture(16, 16, "PHN2Zz4=").is_valid(16));
        assert!(!picture(16, 16, "iVBORw0KGgo\"><script>").is_valid(16));
    }
}
