/*
 * Copyright (c) 2020-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/DistinctNumeric.h>
#include <AK/Variant.h>
#include <LibCompositing/Forward.h>
#include <LibCore/Forward.h>
#include <LibGC/Forward.h>
#include <LibGfx/Forward.h>
#include <LibHTTP/Forward.h>
#include <LibIPC/Forward.h>
#include <LibURL/Forward.h>
#include <LibWeb/CSS/StyleEngineIdentifiers.h>
#include <LibWeb/Export.h>
#include <LibWebCommon/Forward.h>

namespace Web::Fetch::Engine {

class FetchBodyDeliveryGate;
class FetchByteChannel;
class FetchEngineRecord;
class FetchLoad;
class WholeBodyTransport;

}

// NB: The fetch engine can't include LibGC, so these are declared here. A whole-body transport keeps the callbacks
//     that fetch gives it, and an engine record the one that resumes main fetch's wait for a preload, which hold the
//     cells they use in roots.
GC_UNTRACED_CAPTURE(Web::Fetch::Engine::FetchBodyDeliveryGate);
GC_UNTRACED_CAPTURE(Web::Fetch::Engine::FetchByteChannel);
GC_UNTRACED_CAPTURE_WITH_ROOTED_CALLBACKS(Web::Fetch::Engine::FetchEngineRecord);
GC_UNTRACED_CAPTURE(Web::Fetch::Engine::FetchLoad);
GC_UNTRACED_CAPTURE_WITH_ROOTED_CALLBACKS(Web::Fetch::Engine::WholeBodyTransport);
GC_UNTRACED_CAPTURE(HTTP::HeaderList);
GC_UNTRACED_CAPTURE(URL::URL);
GC_UNTRACED_CAPTURE(URL::Origin);

namespace Web {

class EventHandler;
class Page;
class PageClient;
class Resource;
class ResourceLoader;

enum class InvalidateDisplayList;
enum class TraversalDecision;

struct AsyncScrollOperation;
struct RemoteInputEventTarget;

}

namespace Web::Compositor {

class CompositorConnection;
class CompositorContextHandle;
class CompositorHost;
class NavigablePresenter;

}

namespace Web::Painting {

class BackingStore;
enum class PaintCommandCacheMode : u8;

}

namespace Web::Bindings {

class Wrappable;

enum class MediaStreamTrackState : u8;
enum class PredefinedColorSpace : u8;
enum class ReferrerPolicy : u8;
enum class RequestDestination : u8;
enum class RequestPriority : u8;
enum class ResponseType : u8;
enum class ServiceWorkerState : u8;
enum class ServiceWorkerUpdateViaCache : u8;

}

namespace Web::MediaCapture {

class AudioFrameFanout;
class CanvasCaptureMediaStreamTrack;
class CanvasCaptureSource;
class MediaDevices;
class MediaStream;
class MediaStreamTrack;
class TrackMedia;

}

namespace Web::WebRTC {

class IncomingAudioReceiver;
class OutgoingAudioSender;
class PeerConnectionMedia;
class RTCEncodedAudioFrame;
class RTCEncodedVideoFrame;
class RTCRtpReceiver;
class RTCRtpScriptTransform;
class RTCRtpScriptTransformer;
class RTCRtpSender;
class TransformedAudioSink;

}

namespace Web::ContentSecurityPolicy {

class Policy;
class PolicyList;

}

namespace Web::ContentSecurityPolicy::Directives {

class Directive;

}

namespace Web::Crypto {

class CryptoKey;

}

namespace Web::CSS {

enum class PropertyID : u16;

enum class SerializationMode : u8;

class RustStyleValueHandle;

}

namespace Web::CSS::Parser::ValueParserFFI {

struct DeclarationBlock;
struct MediaFeatureEnvironment;

}

namespace Web::DOM::RustFFI {

enum class UpdateLayoutReason : u8;
struct PageHoverLink;

}

namespace Web::DOM {

class AbortController;
class AbortSignal;
class AbstractRange;
class CharacterData;
class Comment;
class Document;
class DocumentFragment;
class DocumentObserver;
class DocumentType;
class Element;
class Event;
class EventHandler;
class EventTarget;
class NamedNodeMap;
class Node;
class ParentNode;
class ProcessingInstruction;
class Range;
class ShadowRoot;
class Text;
class XMLDocument;

enum class StyleEnvironmentChange : u8;
using UpdateLayoutReason = RustFFI::UpdateLayoutReason;

}

namespace Web::Editing {

enum class HistoryAction : u8;

}

namespace Web::Fetch {

class Headers;
class Request;
class Response;

}

namespace Web::Fetch::Engine {

class FetchBodyDeliveryGate;
class FetchByteChannel;
class NetworkTransportHandle;
class WholeBodyTransport;

}

namespace Web::Fetch::Engine::Event {

struct EndOfBody;
struct TransportActivity;

}

namespace Web::Fetch::Fetching {

class PendingResponse;
class RefCountedFlag;

}

namespace Web::Fetch::Infrastructure {

class Body;
class FetchAlgorithms;
class FetchControlBlock;
class FetchController;
class FetchControllerRegistry;
class FetchParams;
class FetchRecord;
class FetchTimingInfo;
class IncrementalReadLoopReadRequest;
class KeepaliveQuotaAccountant;
class Request;
class Response;
class ResponseView;

}

namespace Web::FileAPI {

class Blob;
class File;
class FileList;

}

namespace Web::Geolocation {

struct GeolocationPositionResult;

}

namespace Web::Geometry {

class DOMMatrix;
class DOMMatrixReadOnly;
class DOMPoint;
class DOMPointReadOnly;
class DOMRect;
class DOMRectReadOnly;

}

namespace Web::HTML {

enum class CheckIfUnloadingIsCanceledResult;
enum class HoverUpdatePoint : u8;

class BrowsingContext;
class CheckUnloadingCanceledState;
class ClassicScript;
class CustomElementRegistry;
class DecodedImageData;
class DedicatedWorkerGlobalScope;
class DedicatedWorkerThreadLink;
class DocumentState;
class DOMStringList;
class EventLoop;
class FormAssociatedTextControlElement;
class History;
class HistoryExecutor;
class HTMLAnchorElement;
class HTMLAreaElement;
class HTMLBodyElement;
class HTMLBRElement;
class HTMLButtonElement;
class HTMLCanvasElement;
class HTMLDataListElement;
class HTMLDialogElement;
class HTMLDivElement;
class HTMLElement;
class HTMLEmbedElement;
class HTMLFieldSetElement;
class HTMLFormElement;
class HTMLFrameElement;
class HTMLHeadElement;
class HTMLHtmlElement;
class HTMLIFrameElement;
class HTMLImageElement;
class HTMLInputElement;
class HTMLLabelElement;
class HTMLLegendElement;
class HTMLMediaElement;
class HTMLMetaElement;
class HTMLObjectElement;
class HTMLOptGroupElement;
class HTMLOptionElement;
class HTMLParagraphElement;
class HTMLParser;
class HTMLSelectElement;
class HTMLSlotElement;
class HTMLSummaryElement;
class HTMLTableCaptionElement;
class HTMLTableCellElement;
class HTMLTableColElement;
class HTMLTableElement;
class HTMLTableRowElement;
class HTMLTableSectionElement;
class HTMLTemplateElement;
class HTMLTextAreaElement;
class HTMLTitleElement;
class HTMLVideoElement;
class ImageBitmap;
class LocalNavigable;
class LocalTraversableNavigable;
class Location;
class MessagePort;
class Navigable;
class NavigableContainer;
class Navigation;
struct NavigationAPIMethodTracker;
class NavigationObserver;
class OffscreenCanvas;
class RemoteNavigable;
class RemoteWindow;
class ScriptRegistry;
class SessionHistoryEntry;
class SharedWorkerGlobalScope;
class Storage;
class Window;
class WindowEnvironmentSettingsObject;
class WindowProxy;
class Worker;
class WorkerAgentParent;
class WorkerEnvironmentSettingsObject;
class WorkerGlobalScope;
class WorkletEnvironmentSettingsObject;
class WorkletGlobalScope;

using NavigationType = Bindings::NavigationType;
using PredefinedColorSpace = Bindings::PredefinedColorSpace;
enum class RequireWellFormed;

struct Agent;
class ScriptAbortHandle;
struct EnvironmentSettingsObject;
struct NavigationParams;
struct PreparedNavigation;
struct PaintConfig;
struct PolicyContainer;
struct SourceSnapshotParams;

}

namespace Web::HighResolutionTime {

class Performance;

}

namespace Web::Layout::RustFFI {

struct BegunRead;

}

namespace Web::Layout {

class ForcedReadScope;

using BegunRead = RustFFI::BegunRead;

}

namespace Web::MathML {

class MathMLAnchorElement;
class MathMLElement;

}

namespace Web::MediaSourceExtensions {

class MediaSource;

}

namespace Web::NavigationTiming {

class PerformanceNavigationTiming;

}

namespace Web::NotificationsAPI {

struct NotificationData;

}

namespace Web::PerformanceTimeline {

class PerformanceEntry;

}

namespace Web::Platform {

class Timer;

}

namespace Web::ResourceTiming {

class PerformanceResourceTiming;

}

namespace Web::ServiceWorker {

struct CacheStorageRequest;

class ServiceWorker;
class ServiceWorkerGlobalScope;

using ServiceWorkerState = Bindings::ServiceWorkerState;
using ServiceWorkerUpdateViaCache = Bindings::ServiceWorkerUpdateViaCache;
using WorkerType = Bindings::WorkerType;

}

namespace Web::Streams {

class ReadableStream;
class ReadableStreamDefaultReader;
class ReadRequest;

}

namespace Web::SVG {

class SVGElement;
class SVGForeignObjectElement;
class SVGImageElement;
class SVGMaskElement;
class SVGPatternElement;
class SVGSVGElement;

}

namespace Web::WebAudio {

class AudioWorkletGlobalScope;
class AudioWorkletNode;
class AudioContext;

}

namespace Web::WebIDL {

class CallbackType;
class DOMException;

template<typename ValueType>
class ExceptionOr;

class Promise;

}

namespace Web::XHR {

class FormData;
class XMLHttpRequest;

struct FormDataEntry;

}
