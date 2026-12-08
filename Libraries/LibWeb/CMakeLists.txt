include(libweb_generators)

set(SOURCES
    Animations/Animatable.cpp
    Animations/AnimationEffect.cpp
    Animations/RecordHandles.cpp
    ARIA/ARIAMixin.cpp
    ARIA/AttributeNames.cpp
    ARIA/ReflectedElementsBindingsExports.cpp
    ARIA/Roles.cpp
    Bindings/HostDefined.cpp
    Bindings/MainThreadVM.cpp
    Bindings/PlatformObject.cpp
    Bindings/RustBindingsServices.cpp
    Bindings/RustEventTarget.cpp
    Bindings/Testing.cpp
    Bindings/PrincipalHostDefined.cpp
    Bindings/Wrappable.cpp
    Bindings/WrapperWorld.cpp
    Clipboard/Clipboard.cpp
    Clipboard/ClipboardEvent.cpp
    Compositor/Canvas2DStreamFFI.cpp
    Compositor/CompositorConnection.cpp
    Compositor/CompositorHost.cpp
    Compositor/NavigablePresenter.cpp
    Compositor/RenderClock.cpp
    ContentSecurityPolicy/BlockingAlgorithms.cpp
    ContentSecurityPolicy/Directives/HTMLIntegration.cpp
    ContentSecurityPolicy/Directives/KeywordTrustedTypes.cpp
    ContentSecurityPolicy/SecurityPolicyViolationEvent.cpp
    ContentSecurityPolicy/Violation.cpp
    CookieStore/CookieStore.cpp
    CredentialManagement/CredentialsContainer.cpp
    Crypto/Crypto.cpp
    Crypto/CryptoKey.cpp
    CSS/Angle.cpp
    CSS/ComputedStyleWorkingSet.cpp
    CSS/ComputedValues.cpp
    CSS/RustDeclarationBlock.cpp
    CSS/RustDescriptorBlock.cpp
    CSS/CountersSet.cpp
    CSS/CustomPropertyRegistration.cpp
    CSS/CSS.cpp
    CSS/CSSFontFaceRule.cpp
    CSS/CSSFontFeatureValuesRule.cpp
    CSS/CSSGroupingRule.cpp
    CSS/CSSImportRule.cpp
    CSS/CSSKeyframesRule.cpp
    CSS/CSSNestedDeclarations.cpp
    CSS/CSSRule.cpp
    CSS/CSSRuleList.cpp
    CSS/CSSStyleDeclaration.cpp
    CSS/CSSStyleProperties.cpp
    CSS/CSSStyleRule.cpp
    CSS/CSSStyleSheet.cpp
    CSS/CustomPropertyData.cpp
    CSS/Descriptor.cpp
    CSS/Display.cpp
    CSS/EasingFunction.cpp
    CSS/Fetch.cpp
    CSS/FontComputer.cpp
    CSS/FontFace.cpp
    CSS/FontLoading.cpp
    CSS/FontResolution.cpp
    CSS/FontFaceSet.cpp
    CSS/HighlightRegistry.cpp
    CSS/Invalidation/AdoptedStyleSheetInvalidator.cpp
    CSS/Invalidation/AttributeInvalidator.cpp
    CSS/Invalidation/CustomElementInvalidator.cpp
    CSS/Invalidation/EmbeddedContentInvalidator.cpp
    CSS/Invalidation/ElementStateInvalidator.cpp
    CSS/Invalidation/FormControlInvalidator.cpp
    CSS/Invalidation/LanguageInvalidator.cpp
    CSS/Invalidation/LinkInvalidator.cpp
    CSS/Invalidation/MediaQueryInvalidator.cpp
    CSS/Invalidation/PartInvalidator.cpp
    CSS/Invalidation/PseudoClassInvalidator.cpp
    CSS/Length.cpp
    CSS/MediaList.cpp
    CSS/MediaQueryList.cpp
    CSS/NumericType.cpp
    CSS/Parser/ErrorReporter.cpp
    CSS/Parser/Helpers.cpp
    CSS/Parser/Parser.cpp
    CSS/Parser/RustValueParsing.cpp
    CSS/Parser/RustSyntaxParsing.cpp
    CSS/Parser/SelectorParsing.cpp
    CSS/Resolution.cpp
    CSS/Screen.cpp
    CSS/ScrollStateContainerQuery.cpp
    CSS/Selector.cpp
    CSS/SelectorMatching.cpp
    CSS/Serialize.cpp
    CSS/Sizing.cpp
    CSS/DevToolsAppliedStyleRules.cpp
    CSS/StyleComputer.cpp
    CSS/StyleEngineBridge.cpp
    CSS/StyleEngineInput.cpp
    CSS/StyleInvalidation.cpp
    CSS/StyleProperty.cpp
    CSS/StylePropertyMapReadOnly.cpp
    CSS/Zoom.cpp
    CSS/StyleScope.cpp
    CSS/StyleSheetIdentifier.cpp
    CSS/StyleSheetImport.cpp
    CSS/StyleSheetInvalidation.cpp
    CSS/StyleSheetState.cpp
    CSS/StyleValues/CalculatedStyleValue.cpp
    CSS/StyleValues/ColorStyleValue.cpp
    CSS/StyleValues/CursorStyleValue.cpp
    CSS/StyleValues/LengthStyleValue.cpp
    CSS/StyleValues/StyleValue.cpp
    CSS/StyleValues/StyleValueList.cpp
    CSS/Supports.cpp
    CSS/SyntaxHighlighter/SyntaxHighlighter.cpp
    CSS/URL.cpp
    CSS/UpdateStyle.cpp
    CSS/VisualViewport.cpp
    DOM/AbortController.cpp
    DOM/AbortSignal.cpp
    DOM/AbstractElement.cpp
    DOM/AbstractRange.cpp
    DOM/AccessibilityChangeTracker.cpp
    DOM/AccessibilityTreeNode.cpp
    DOM/AdoptedStyleSheets.cpp
    DOM/AnchorNameMap.cpp
    DOM/Attr.cpp
    DOM/ElementData.cpp
    DOM/CDATASection.cpp
    DOM/CharacterData.cpp
    DOM/ClassNames.cpp
    DOM/Comment.cpp
    DOM/CommitMessages.cpp
    DOM/CustomEvent.cpp
    DOM/Document.cpp
    DOM/DocumentHighlightStyles.cpp
    DOM/DocumentBindingsExports.cpp
    DOM/DocumentFragment.cpp
    DOM/DocumentLoadEventDelayer.cpp
    DOM/DocumentLoading.cpp
    DOM/DocumentObserver.cpp
    DOM/DocumentType.cpp
    DOM/DOMEventListener.cpp
    DOM/DOMImplementation.cpp
    DOM/DOMTokenList.cpp
    DOM/EditingHostManager.cpp
    DOM/Element.cpp
    DOM/ElementBindingsExports.cpp
    DOM/ElementFactory.cpp
    DOM/ElementObjects.cpp
    DOM/Event.cpp
    DOM/EventDispatcher.cpp
    DOM/EventTarget.cpp
    DOM/FragmentDirective.cpp
    DOM/HTMLCollection.cpp
    DOM/IDLEventListener.cpp
    DOM/LiveNodeList.cpp
    DOM/MutationObserver.cpp
    DOM/MutationType.cpp
    DOM/NamedNodeMap.cpp
    DOM/Node.cpp
    DOM/NodeBindingsExports.cpp
    DOM/NodeClassSteps.cpp
    DOM/NodeIdentity.cpp
    DOM/NodeList.cpp
    DOM/NodeObjects.cpp
    DOM/ParentNode.cpp
    DOM/Position.cpp
    DOM/ProcessingInstruction.cpp
    DOM/PseudoElement.cpp
    DOM/QualifiedName.cpp
    DOM/Range.cpp
    DOM/RootedNodeList.cpp
    DOM/SelectorQuery.cpp
    DOM/ShadowRoot.cpp
    DOM/Slottable.cpp
    DOM/StaticNodeList.cpp
    DOM/StaticRange.cpp
    DOM/SubtreeInsertionScope.cpp
    DOM/StyleElementBase.cpp
    DOM/Text.cpp
    DOM/Utils.cpp
    DOM/XMLDocument.cpp
    DOMURL/DOMURL.cpp
    Dump.cpp
    Editing/ClipboardSanitizer.cpp
    Editing/EditingHistory.cpp
    Editing/LegacyFontStyle.cpp
    Editing/Internal/Algorithms.cpp
    Editing/ReplacementStyleCleanup.cpp
    Editing/TextReplacement.cpp
    EventTiming/EventTiming.cpp
    Fetch/Fetching/AgentFetching.cpp
    Fetch/Fetching/BodyStreamPullSource.cpp
    Fetch/Fetching/ClientContextSnapshots.cpp
    Fetch/Fetching/FetchEventSink.cpp
    Fetch/FetchMethod.cpp
    Fetch/Headers.cpp
    Fetch/Infrastructure/FetchAlgorithms.cpp
    Fetch/Infrastructure/FetchController.cpp
    Fetch/Infrastructure/FetchControllerRegistry.cpp
    Fetch/Infrastructure/FetchRecord.cpp
    Fetch/Infrastructure/HTTP/Bodies.cpp
    Fetch/Infrastructure/HTTP/ResponseView.cpp
    Fetch/Infrastructure/IncrementalReadLoopReadRequest.cpp
    Fetch/Infrastructure/Task.cpp
    Fetch/Request.cpp
    Fetch/Response.cpp
    FileAPI/Blob.cpp
    FileAPI/BlobURLStore.cpp
    FileAPI/File.cpp
    FileAPI/FileList.cpp
    FileSystem/Locks.cpp
    Gamepad/EventNames.cpp
    Gamepad/GamepadRegistry.cpp
    Gamepad/NavigatorGamepad.cpp
    Geolocation/Geolocation.cpp
    Geolocation/GeolocationCoordinates.cpp
    Geometry/DOMMatrixReadOnly.cpp
    Geometry/DOMPoint.cpp
    Geometry/DOMPointReadOnly.cpp
    Geometry/DOMRect.cpp
    Geometry/DOMRectReadOnly.cpp
    HighResolutionTime/TimeOrigin.cpp
    HTML/AnimationFrameCallbackDriver.cpp
    HTML/AttributeNames.cpp
    HTML/AutoplaySettings.cpp
    HTML/BarProp.cpp
    HTML/BeforeUnloadEvent.cpp
    HTML/BroadcastChannel.cpp
    HTML/BrowsingContext.cpp
    HTML/Canvas/Canvas2DContextBase.cpp
    HTML/Canvas/CanvasHost.cpp
    HTML/Canvas/PredefinedColorSpace.cpp
    HTML/Canvas/SerializeBitmap.cpp
    HTML/CheckUnloadingCanceledState.cpp
    HTML/CommandEvent.cpp
    HTML/CORSSettingAttribute.cpp
    HTML/CrossOrigin/AbstractOperations.cpp
    HTML/CustomElements/CustomElementDefinition.cpp
    HTML/CustomElements/CustomElementAlgorithms.cpp
    HTML/CustomElements/CustomElementName.cpp
    HTML/CustomElements/CustomElementRegistry.cpp
    HTML/CustomElements/CustomStateSet.cpp
    HTML/DecodedImageData.cpp
    HTML/DedicatedWorkerGlobalScope.cpp
    HTML/DocumentState.cpp
    HTML/DOMParser.cpp
    HTML/DOMStringList.cpp
    HTML/DOMStringMap.cpp
    HTML/DragDataStore.cpp
    HTML/DragEvent.cpp
    HTML/ElementInternals.cpp
    HTML/ErrorEvent.cpp
    HTML/EventLoop/ClockPlan.cpp
    HTML/EventLoop/EventLoop.cpp
    HTML/EventLoop/FrameCompletion.cpp
    HTML/EventLoop/Task.cpp
    HTML/EventLoop/TaskQueue.cpp
    HTML/EventNames.cpp
    HTML/EventSource.cpp
    HTML/External.cpp
    HTML/FormAssociatedElement.cpp
    HTML/FormControlInfrastructure.cpp
    HTML/FormDataEvent.cpp
    HTML/GlobalScopeBindingsExports.cpp
    HTML/HashChangeEvent.cpp
    HTML/History.cpp
    HTML/HistoryExecutor.cpp
    HTML/HTMLAllCollection.cpp
    HTML/HTMLCanvasElement.cpp
    HTML/HTMLDocument.cpp
    HTML/HTMLElement.cpp
    HTML/HTMLEmbedElement.cpp
    HTML/HTMLFormControlsCollection.cpp
    HTML/HTMLFrameElement.cpp
    HTML/HTMLHtmlElement.cpp
    HTML/HTMLIFrameElement.cpp
    HTML/HTMLImageElement.cpp
    HTML/HTMLInputElement.cpp
    HTML/HTMLInsertion.cpp
    HTML/HTMLLinkElement.cpp
    HTML/HTMLMediaElement.cpp
    HTML/MediaControls.cpp
    HTML/MediaStatistics.cpp
    HTML/HTMLObjectElement.cpp
    HTML/HTMLOptionsCollection.cpp
    HTML/HTMLOrSVGOrMathMLElement.cpp
    HTML/HTMLScriptElement.cpp
    HTML/HTMLStyleElement.cpp
    HTML/HTMLTextAreaElement.cpp
    HTML/HTMLTrackElement.cpp
    HTML/HTMLVideoElement.cpp
    HTML/ImageBitmap.cpp
    HTML/ImageBitmapRenderingContext.cpp
    HTML/LocalNavigable.cpp
    HTML/LocalTraversableNavigable.cpp
    HTML/Location.cpp
    HTML/MediaError.cpp
    HTML/MediaStreamPlayback.cpp
    HTML/MediaTrackBase.cpp
    HTML/MessageEvent.cpp
    HTML/MessagePort.cpp
    HTML/MimeTypeArray.cpp
    HTML/Navigable.cpp
    HTML/NavigableContainer.cpp
    HTML/NavigateParams.cpp
    HTML/Navigation.cpp
    HTML/NavigationSourceSnapshot.cpp
    HTML/NavigationObserver.cpp
    HTML/NavigationParams.cpp
    HTML/NavigationParamsDescriptor.cpp
    HTML/Navigator.cpp
    HTML/NavigatorBeacon.cpp
    HTML/Numbers.cpp
    HTML/OffscreenCanvas.cpp
    HTML/PageTransitionEvent.cpp
    HTML/Parser/HTMLEncodingDetection.cpp
    HTML/Parser/HTMLParser.cpp
    HTML/Parser/IncrementalDocumentParser.cpp
    HTML/Parser/SpeculativeHTMLParser.cpp
    HTML/Parser/TokenDump.cpp
    HTML/PluginArray.cpp
    HTML/PolicyContainerFromFetchResponse.cpp
    HTML/PreparedNavigationDescriptor.cpp
    HTML/PopStateEvent.cpp
    HTML/PotentialCORSRequest.cpp
    HTML/PreloadEntry.cpp
    HTML/RadioNodeList.cpp
    HTML/RemoteNavigable.cpp
    HTML/RemoteWindow.cpp
    HTML/SanitizerConfiguration.cpp
    HTML/Scripting/Agent.cpp
    HTML/Scripting/ClassicScript.cpp
    HTML/Scripting/ConsoleInputCompletion.cpp
    HTML/Scripting/DevToolsConsole.cpp
    HTML/Scripting/DevToolsObjectTable.cpp
    HTML/Scripting/Environments.cpp
    HTML/Scripting/FetchClient.cpp
    HTML/Scripting/Fetching.cpp
    HTML/Scripting/ImportMap.cpp
    HTML/Scripting/ImportMapParseResult.cpp
    HTML/Scripting/ModuleMap.cpp
    HTML/Scripting/ModuleScript.cpp
    HTML/Scripting/Script.cpp
    HTML/Scripting/ScriptAbortHandle.cpp
    HTML/Scripting/ScriptCompilation.cpp
    HTML/Scripting/ScriptDebugger.cpp
    HTML/Scripting/ScriptRegistry.cpp
    HTML/Scripting/SimilarOriginWindowAgent.cpp
    HTML/Scripting/TemporaryExecutionContext.cpp
    HTML/Scripting/WindowEnvironmentSettingsObject.cpp
    HTML/Scripting/WindowRealm.cpp
    HTML/Scripting/WorkerAgent.cpp
    HTML/Scripting/WorkerEnvironmentSettingsObject.cpp
    HTML/Scripting/WorkletEnvironmentSettingsObject.cpp
    HTML/SessionHistoryEntry.cpp
    HTML/SharedResourceRequest.cpp
    HTML/SharedWorkerGlobalScope.cpp
    HTML/SourceSnapshotParams.cpp
    HTML/TargetSnapshotParams.cpp
    HTML/Storage.cpp
    HTML/StructuredSerialize.cpp
    HTML/StructuredSerializeRustIntegration.cpp
    HTML/SubmitEvent.cpp
    HTML/SyntaxHighlighter/SyntaxHighlighter.cpp
    HTML/TagNames.cpp
    HTML/TextTrack.cpp
    HTML/TextTrackList.cpp
    HTML/Timer.cpp
    HTML/TimeRanges.cpp
    HTML/ToggleEvent.cpp
    HTML/TokenizedFeatures.cpp
    HTML/TrackEvent.cpp
    HTML/UserActivation.cpp
    HTML/UserNavigationInvolvement.cpp
    HTML/UniversalGlobalScope.cpp
    HTML/VisibilityStateEntry.cpp
    HTML/WebViewHints.cpp
    HTML/Window.cpp
    HTML/WindowOrWorkerGlobalScope.cpp
    HTML/WindowProxy.cpp
    HTML/Worker.cpp
    HTML/WorkerAgentParent.cpp
    HTML/WorkerDebugConsoleClient.cpp
    HTML/WorkerGlobalScope.cpp
    HTML/WorkerLocation.cpp
    HTML/WorkerNavigator.cpp
    HTML/Worklet.cpp
    HTML/WorkletGlobalScope.cpp
    IndexedDB/IDBFactory.cpp
    IndexedDB/IndexedDBClient.cpp
    IndexedDB/Inspection.cpp
    IndexedDB/RustIntegration.cpp
    Infra/ByteSequences.cpp
    Infra/JSON.cpp
    Internals/InternalGamepad.cpp
    Internals/Internals.cpp
    Internals/InternalsBase.cpp
    Internals/WebUI.cpp
    IntersectionObserver/IntersectionObserver.cpp
    Layout/LayoutRustBridge.cpp
    Layout/Node.cpp
    Layout/NodeArena.cpp
    Layout/RenderDocument.cpp
    Layout/UpdateLayout.cpp
    Loader/FileRequest.cpp
    Loader/ResourceLoader.cpp
    Loader/SourceHighlighter.cpp
    MathML/AttributeNames.cpp
    MathML/MathMLElement.cpp
    MathML/TagNames.cpp
    MediaCapabilitiesAPI/MediaCapabilities.cpp
    MediaClient/Client.cpp
    MediaClient/ClientConnection.cpp
    MediaClient/RemoteLiveSource.cpp
    MediaClient/RemoteMediaStream.cpp
    MediaClient/RemotePlaybackManager.cpp
    MediaClient/Track.cpp
    MediaCapture/CameraVideoSource.cpp
    MediaCapture/CanvasCaptureMediaStreamTrack.cpp
    MediaCapture/EncodedVideoSource.cpp
    MediaCapture/MediaDeviceInfo.cpp
    MediaCapture/MediaDevices.cpp
    MediaCapture/MediaStream.cpp
    MediaCapture/MediaStreamTrack.cpp
    MediaCapture/VideoPictureSource.cpp
    MediaCapture/VideoTrackEncoder.cpp
    MediaSession/ActiveMediaSessionTracker.cpp
    MediaSession/MediaSession.cpp
    MediaSourceExtensions/MediaSource.cpp
    MixedContent/SettingsObject.cpp
    Namespace.cpp
    NavigationTiming/PerformanceNavigationTiming.cpp
    NotificationsAPI/Notification.cpp
    Page/AutoScrollHandler.cpp
    Page/EventHandler.cpp
    Page/MiddleButtonScrollHandler.cpp
    Page/Page.cpp
    Page/PageCursor.cpp
    Page/PageHoverLink.cpp
    Page/RenderingStats.cpp
    Page/ScreenWakeLockHandle.cpp
    Painting/BoxViews.cpp
    Painting/PaintFacts.cpp
    Painting/DocumentPaintState.cpp
    Painting/HitTestQuery.cpp
    Painting/HitTestResult.cpp
    Painting/PaintingRustBridge.cpp
    Painting/Scrolling.cpp
    Painting/ScrollSnap.cpp
    PermissionsAPI/Permissions.cpp
    PermissionsAPI/PermissionStore.cpp
    PictureInPicture/PictureInPictureController.cpp
    PictureInPicture/PictureInPictureEvent.cpp
    PictureInPicture/PictureInPictureWindow.cpp
    PointerLock/PointerLock.cpp
    Platform/EventLoopPlugin.cpp
    Platform/FontPlugin.cpp
    Platform/ImageCodecPlugin.cpp
    Platform/RemoteImageCodecPlugin.cpp
    Platform/ThreadPoolWork.cpp
    Platform/Timer.cpp
    RequestIdleCallback/IdleDeadline.cpp
    ResizeObserver/ResizeObserver.cpp
    ResourceTiming/PerformanceResourceTiming.cpp
    Selection/Selection.cpp
    ServiceWorker/Cache.cpp
    ServiceWorker/EventNames.cpp
    ServiceWorker/HandleFetch.cpp
    ServiceWorker/RustIntegration.cpp
    ServiceWorker/ServiceWorkerGlobalScope.cpp
    Speech/SpeechSynthesis.cpp
    StorageAPI/StorageAreaMirrorClient.cpp
    StorageAPI/StorageKey.cpp
    StorageAPI/StorageManager.cpp
    Streams/ReadableStream.cpp
    SVG/AttributeNames.cpp
    SVG/SVGDecodedImageData.cpp
    SVG/SVGElement.cpp
    SVG/SVGFEImageElement.cpp
    SVG/SVGGeometryElement.cpp
    SVG/SVGGraphicsElement.cpp
    SVG/SVGImageElement.cpp
    SVG/SVGLength.cpp
    SVG/SVGLengthValue.cpp
    SVG/SVGPatternElement.cpp
    SVG/SVGResourceDocument.cpp
    SVG/SVGStyleElement.cpp
    SVG/SVGSVGElement.cpp
    SVG/SVGTextContentElement.cpp
    SVG/SVGTextPositioningElement.cpp
    SVG/SVGUseElement.cpp
    SVG/SVGViewElement.cpp
    SVG/TagNames.cpp
    Translation/DocumentTranslator.cpp
    TrustedTypes/InjectionSink.cpp
    TrustedTypes/RequireTrustedTypesForDirective.cpp
    TrustedTypes/TrustedHTML.cpp
    TrustedTypes/TrustedHTMLParserOptions.cpp
    TrustedTypes/TrustedScript.cpp
    TrustedTypes/TrustedScriptURL.cpp
    TrustedTypes/TrustedTypePolicy.cpp
    TrustedTypes/TrustedTypePolicyFactory.cpp
    UIEvents/CompositionEvent.cpp
    UIEvents/EventNames.cpp
    UIEvents/InputEvent.cpp
    UIEvents/InputTypes.cpp
    UIEvents/KeyboardEvent.cpp
    UIEvents/MouseEvent.cpp
    UIEvents/PointerTypes.cpp
    UIEvents/Touch.cpp
    UIEvents/UIEvent.cpp
    ViewTransition/ViewTransition.cpp
    WebLocks/AbstractOperations.cpp
    WebLocks/LockManager.cpp
    WebAssembly/WebAssembly.cpp
    WebAuthentication/Ceremony.cpp
    WebAudio/AnalyserNode.cpp
    WebAudio/AudioWorklet.cpp
    WebAudio/AudioWorkletGlobalScope.cpp
    WebAudio/AudioWorkletNode.cpp
    WebAudio/AudioWorkletProcessor.cpp
    WebAudio/AudioContext.cpp
    WebAudio/AudioServerConnection.cpp
    WebAudio/BaseAudioContext.cpp
    WebAudio/MediaStreamAudioDestinationNode.cpp
    WebAudio/MediaStreamAudioSourceNode.cpp
    WebDriver/Actions.cpp
    WebDriver/BiDi/BiDi.cpp
    WebDriver/BiDi/BrowsingContext.cpp
    WebDriver/BiDi/Input.cpp
    WebDriver/BiDi/Network.cpp
    WebDriver/BiDi/RemoteValue.cpp
    WebDriver/BiDi/Script.cpp
    WebDriver/Contexts.cpp
    WebDriver/ElementLocationStrategies.cpp
    WebDriver/ElementReference.cpp
    WebDriver/ExecuteScript.cpp
    WebDriver/InputSource.cpp
    WebDriver/InputState.cpp
    WebDriver/JSON.cpp
    WebDriver/Screenshot.cpp
    WebDriver/UserPrompt.cpp
    WebExtensions/ContentScripts.cpp
    WebExtensions/ExtensionAPI.cpp
    WebGL/WebGLRenderingContextBase.cpp
    WebIDL/AbstractOperations.cpp
    WebIDL/CallbackType.cpp
    WebIDL/DOMException.cpp
    WebIDL/Promise.cpp
    WebIDL/QuotaExceededError.cpp
    WebRTC/RTCDataChannel.cpp
    WebRTC/RTCEncodedAudioFrame.cpp
    WebRTC/RTCEncodedVideoFrame.cpp
    WebRTC/RTCError.cpp
    WebRTC/RTCPeerConnection.cpp
    WebRTC/RTCRtpCapabilities.cpp
    WebRTC/RTCRtpReceiver.cpp
    WebRTC/RTCRtpScriptTransform.cpp
    WebRTC/RTCRtpScriptTransformer.cpp
    WebRTC/RTCRtpSender.cpp
    WebRTC/RTCRtpTransceiver.cpp
    WebRTC/RTCSessionDescription.cpp
    WebRTC/RTCTransformEvent.cpp
    WebRTC/WebRTCAgent.cpp
    WebSockets/WebSocket.cpp
    WebVTT/VTTCue.cpp
    XHR/FormData.cpp
    XHR/XMLHttpRequest.cpp
    XLink/AttributeNames.cpp
    XML/XMLParser.cpp
)


generate_css_implementation()

generate_html_implementation()

generate_picture_in_picture_implementation()

generate_web_extensions_implementation()

set(GENERATED_SOURCES
    CSS/DefaultStyleSheetSource.cpp
    CSS/DescriptorID.cpp
    CSS/Enums.cpp
    CSS/GeneratedCSSNumericFactoryMethods.idl
    CSS/Keyword.cpp
    CSS/MediaFeatureID.h
    CSS/PropertyID.cpp
    CSS/PseudoClass.h
    CSS/PseudoElement.cpp
    CSS/QuirksModeStyleSheetSource.cpp
    CSS/TransformFunctions.h
    CSS/Units.cpp
    MathML/MathMLStyleSheetSource.cpp
    SVG/SVGStyleSheetSource.cpp
    HTML/MediaControlsDOM.cpp
    PictureInPicture/PictureInPicturePlayerDOM.cpp
    WebExtensions/ExtensionAPISurfaceScriptSource.cpp
)

ladybird_lib(LibWeb web EXPLICIT_SYMBOL_EXPORT)
# LibJS's C++ API is part of this library, over the Rust runtime that the library's crate builds below
# (Libraries/LibJS/CMakeLists.txt). The API's objects export JS_API, and so does the library's own code that includes
# LibJS's headers.
target_sources(LibWeb PRIVATE $<TARGET_OBJECTS:LibJSObjects>)
target_compile_definitions(LibWeb PRIVATE LibJS_EXPORTS)
target_link_libraries(LibWeb PUBLIC LibCompositing LibFetch LibWebCommon LibJSHeaders)

target_link_libraries(LibWeb PRIVATE LibCore LibCrypto LibHTTP LibGfx LibIPC LibRegex LibSyntax LibTextCodec LibUnicode LibAudio LibCamera LibMedia LibMediaClient LibMediaCodecs LibXML LibURL LibRequests LibGC LibImageDecoderClient LibThreading LibWebRTCClient)

# libweb_rust writes the prefix of a node, and the id of its class in the cell header, before C++ constructs the node
# over them with a constructor that leaves them as they are (see DOM::RustMadePrefix and GC::Cell's
# EmbedderTypeIdIsWritten). GCC's lifetime dead store elimination takes an object's storage to hold nothing before its
# constructor runs, and so may write over what such a constructor does not initialize, as it did when it merged the
# stores of the cell header into one that cleared the class id.
if (CMAKE_CXX_COMPILER_ID STREQUAL "GNU")
    target_compile_options(LibWeb PRIVATE -fno-lifetime-dse)
endif()

# The library's Rust code: the bindings crate, which depends on the LibJS runtime and on libweb_rust, so that one archive
# holds all three and the runtime is in the process once. The runtime's features are LibJS's.
import_rust_crate(
    MANIFEST_PATH Bindings/Rust/Cargo.toml
    CRATE_NAME libweb_bindings_rust
    NO_DEFAULT_FEATURES
    FEATURES ${LIBJS_RUST_FEATURES}
    # The copy of libgfx_rust in this crate, which TestRustCrateCopies reaches by name.
    KEEP_SYMBOLS ladybird_gfx_register_rust_crate_copy
    # The bindings of the interfaces implemented in Rust, which generating the bindings writes and the crate includes.
    ENVIRONMENT "LIBWEB_RUST_BINDINGS=${CMAKE_CURRENT_BINARY_DIR}/Bindings/RustBindings.rs"
)
# The headers that the build script of libweb_rust, which the archive bundles, writes.
sync_rust_crate_ffi_headers(
    CRATE_NAME libweb_rust
    PRODUCED_BY libweb_bindings_rust
    FFI_OUTPUT_DIR "${CMAKE_CURRENT_BINARY_DIR}"
    FFI_HEADERS
        HTML/Parser/RustFFI.h
        RustFFI.h
        WebAudio/RustFFI.h
        SVG/ParserRustFFI.h
        SelectorRustFFI.h
        StyleValueRustFFI.h
        ValueParserRustFFI.h
        ComputedValuesRustFFI.h
        StyleEngineRustFFI.h
        StyleEngineStateFactsGenerated.inc
        SelectorStateFactsGenerated.inc
        Layout/TreeBuilderRustFFI.h
        Layout/LayoutRustFFI.h
        Compositor/RenderClockRustFFI.h
        Animations/RustFFI.h
        DOM/RustFFI.h
        DOM/NodeClassHeadersGenerated.h
        DOM/NodeClassesGenerated.h
        HTML/HTMLAnchorElement.h
        HTML/HTMLAreaElement.h
        HTML/HTMLAudioElement.h
        HTML/HTMLBRElement.h
        HTML/HTMLBaseElement.h
        HTML/HTMLBodyElement.h
        HTML/HTMLButtonElement.h
        HTML/HTMLDListElement.h
        HTML/HTMLDataElement.h
        HTML/HTMLDataListElement.h
        HTML/HTMLDetailsElement.h
        HTML/HTMLDialogElement.h
        HTML/HTMLDirectoryElement.h
        HTML/HTMLDivElement.h
        HTML/HTMLFieldSetElement.h
        HTML/HTMLFontElement.h
        HTML/HTMLFormElement.h
        HTML/HTMLFrameSetElement.h
        HTML/HTMLHRElement.h
        HTML/HTMLHeadElement.h
        HTML/HTMLHeadingElement.h
        HTML/HTMLLIElement.h
        HTML/HTMLLabelElement.h
        HTML/HTMLLegendElement.h
        HTML/HTMLMapElement.h
        HTML/HTMLMarqueeElement.h
        HTML/HTMLMenuElement.h
        HTML/HTMLMetaElement.h
        HTML/HTMLMeterElement.h
        HTML/HTMLModElement.h
        HTML/HTMLOListElement.h
        HTML/HTMLOptGroupElement.h
        HTML/HTMLOptionElement.h
        HTML/HTMLOutputElement.h
        HTML/HTMLParagraphElement.h
        HTML/HTMLParamElement.h
        HTML/HTMLPictureElement.h
        HTML/HTMLPreElement.h
        HTML/HTMLProgressElement.h
        HTML/HTMLQuoteElement.h
        HTML/HTMLScriptElement.h
        HTML/HTMLSelectElement.h
        HTML/HTMLSelectedContentElement.h
        HTML/HTMLSlotElement.h
        HTML/HTMLSourceElement.h
        HTML/HTMLSpanElement.h
        HTML/HTMLSummaryElement.h
        HTML/HTMLTableCaptionElement.h
        HTML/HTMLTableCellElement.h
        HTML/HTMLTableColElement.h
        HTML/HTMLTableElement.h
        HTML/HTMLTableRowElement.h
        HTML/HTMLTableSectionElement.h
        HTML/HTMLTemplateElement.h
        HTML/HTMLTimeElement.h
        HTML/HTMLTitleElement.h
        HTML/HTMLUListElement.h
        HTML/HTMLUnknownElement.h
        MathML/MathMLAnchorElement.h
        MathML/MathMLMiElement.h
        MathML/MathMLMspaceElement.h
        SVG/SVGAElement.h
        SVG/SVGAnimateElement.h
        SVG/SVGAnimateMotionElement.h
        SVG/SVGDefsElement.h
        SVG/SVGCircleElement.h
        SVG/SVGClipPathElement.h
        SVG/SVGDescElement.h
        SVG/SVGEllipseElement.h
        SVG/SVGFEBlendElement.h
        SVG/SVGFEColorMatrixElement.h
        SVG/SVGFEComponentTransferElement.h
        SVG/SVGFECompositeElement.h
        SVG/SVGFEConvolveMatrixElement.h
        SVG/SVGFEDiffuseLightingElement.h
        SVG/SVGFEDisplacementMapElement.h
        SVG/SVGFEDistantLightElement.h
        SVG/SVGFEDropShadowElement.h
        SVG/SVGFEFloodElement.h
        SVG/SVGFEFuncAElement.h
        SVG/SVGFEFuncBElement.h
        SVG/SVGFEFuncGElement.h
        SVG/SVGFEFuncRElement.h
        SVG/SVGFEGaussianBlurElement.h
        SVG/SVGFEMergeElement.h
        SVG/SVGFEMergeNodeElement.h
        SVG/SVGFEMorphologyElement.h
        SVG/SVGFEOffsetElement.h
        SVG/SVGFEPointLightElement.h
        SVG/SVGFESpecularLightingElement.h
        SVG/SVGFESpotLightElement.h
        SVG/SVGFETurbulenceElement.h
        SVG/SVGFilterElement.h
        SVG/SVGForeignObjectElement.h
        SVG/SVGGElement.h
        SVG/SVGLinearGradientElement.h
        SVG/SVGLineElement.h
        SVG/SVGMarkerElement.h
        SVG/SVGMaskElement.h
        SVG/SVGMetadataElement.h
        SVG/SVGMPathElement.h
        SVG/SVGPathElement.h
        SVG/SVGPolygonElement.h
        SVG/SVGPolylineElement.h
        SVG/SVGRadialGradientElement.h
        SVG/SVGRectElement.h
        SVG/SVGScriptElement.h
        SVG/SVGSetElement.h
        SVG/SVGStopElement.h
        SVG/SVGSwitchElement.h
        SVG/SVGSymbolElement.h
        SVG/SVGTSpanElement.h
        SVG/SVGTextElement.h
        SVG/SVGTextPathElement.h
        SVG/SVGTitleElement.h
)
add_dependencies(LibWeb libweb_rust-ffi-headers)
# The header of the media client's C ABI, which the build script of libmediaclient_rust, in the archive, writes.
sync_rust_crate_ffi_headers(
    CRATE_NAME libmediaclient_rust
    PRODUCED_BY libweb_bindings_rust
    FFI_OUTPUT_DIR "${CMAKE_CURRENT_BINARY_DIR}"
    FFI_HEADERS MediaClient/RustFFI.h
)
add_dependencies(LibWeb libmediaclient_rust-ffi-headers)
target_link_libraries(libweb_bindings_rust INTERFACE LibGfx LibGC LibUnicode)
# The copy of libgfx_rust in the archive calls HarfBuzz, which it leaves to its users to link.
target_link_libraries(libweb_bindings_rust INTERFACE $<LINK_ONLY:harfbuzz>)
test_rust_crate(MANIFEST_PATH Bindings/Rust/Cargo.toml CRATE_NAME libweb_bindings_rust)
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libweb_rust)

target_link_libraries(LibWeb PRIVATE libweb_bindings_rust)
get_target_property(_libweb_rust_lib libweb_bindings_rust IMPORTED_LOCATION)
set_property(SOURCE HTML/Parser/HTMLParser.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libweb_rust_lib})
set_property(SOURCE HTML/Parser/SpeculativeHTMLParser.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libweb_rust_lib})
if ((LINUX OR BSD) AND NOT BUILD_SHARED_LIBS)
    target_link_options(LibWeb INTERFACE LINKER:--allow-multiple-definition)
endif()

if(NOT BUILD_SHARED_LIBS)
    add_custom_command(TARGET LibWeb POST_BUILD
        COMMAND ${CMAKE_AR} -x $<TARGET_FILE:libweb_bindings_rust>
        COMMAND ${CMAKE_AR} -qS $<TARGET_FILE:LibWeb> *.o
        COMMAND ${CMAKE_RANLIB} $<TARGET_FILE:LibWeb>
        COMMAND ${CMAKE_COMMAND} -E remove -f *.o
        WORKING_DIRECTORY ${CMAKE_CURRENT_BINARY_DIR}/rust_merge_tmp
        COMMENT "Merging Rust archive into LibWeb"
    )
    file(MAKE_DIRECTORY ${CMAKE_CURRENT_BINARY_DIR}/rust_merge_tmp)

    # POST_BUILD steps don't track inputs, so when a Rust archive changes
    # ninja leaves liblagom-web.a alone and the merged archive ends up with
    # stale Rust objects. Force the C++ FFI bridge files to depend on the
    # Rust archives: when they change, LibWeb re-archives, and POST_BUILD
    # re-merges the fresh Rust objects.
    set_property(SOURCE CSS/Parser/RustSyntaxParsing.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libweb_rust_lib})
    set_property(SOURCE HTML/Parser/HTMLEncodingDetection.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libweb_rust_lib})
    set_property(SOURCE Layout/LayoutRustBridge.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libweb_rust_lib})
    set_property(SOURCE Layout/UpdateLayout.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libweb_rust_lib})
    set_property(SOURCE Painting/PaintingRustBridge.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libweb_rust_lib})
endif()

if (HAS_FONTCONFIG)
    target_link_libraries(LibWeb PRIVATE Fontconfig::Fontconfig)
endif()

generate_js_bindings(LibWeb)
# The bindings crate includes the Rust bindings that generating the bindings writes.
add_dependencies(libweb_bindings_rust-build generate_bindings)
