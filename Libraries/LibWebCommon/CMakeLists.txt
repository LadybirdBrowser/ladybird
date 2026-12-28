set(SOURCES
    Clipboard/SystemClipboard.cpp
    ContentSecurityPolicy/Directives/Directive.cpp
    ContentSecurityPolicy/Directives/Names.cpp
    ContentSecurityPolicy/Policy.cpp
    ContentSecurityPolicy/PolicyList.cpp
    ContentSecurityPolicy/RemoteViolationDirective.cpp
    CSS/PreferredColorScheme.cpp
    CSS/StyleSheetIdentifier.cpp
    CSS/SystemColor.cpp
    DOM/AncestorOrigins.cpp
    Fetch/Infrastructure/DataURL.cpp
    Fetch/Infrastructure/HTTP/CORS.cpp
    Fetch/Infrastructure/HTTP/MIME.cpp
    Fetch/Infrastructure/HTTP/Statuses.cpp
    Fetch/Infrastructure/URL.cpp
    FileAPI/BlobURLStore.cpp
    FileAPI/SerializedBlobURLEntry.cpp
    FileSystem/FileSystemRequest.cpp
    Gamepad/GamepadInput.cpp
    Gamepad/GamepadSharedState.cpp
    Gamepad/GamepadStateBuffer.cpp
    HighResolutionTime/Clocks.cpp
    HTML/AutoplayPolicy.cpp
    IndexedDB/Backend.cpp
    HTML/BrowsingContext.cpp
    HTML/CORSSettingAttribute.cpp
    HTML/CrossOrigin/OpenerPolicy.cpp
    HTML/CrossOrigin/OpenerPolicyEnforcement.cpp
    HTML/DocumentLoading.cpp
    HTML/EmbedderPolicy.cpp
    HTML/FileFilter.cpp
    HTML/NavigationPopulationRequest.cpp
    HTML/NavigationSourceSnapshot.cpp
    HTML/PolicyContainers.cpp
    HTML/POSTResource.cpp
    HTML/RegistrableDomainSuffix.cpp
    HTML/RendererSeed.cpp
    HTML/ReplicatedNavigableState.cpp
    HTML/SandboxingFlagSet.cpp
    HTML/Scripting/EnvironmentId.cpp
    HTML/Scripting/SerializedEnvironmentSettingsObject.cpp
    HTML/SelectedFile.cpp
    HTML/SelectItem.cpp
    HTML/SerializationRecords.cpp
    HTML/SessionHistoryEntryDescriptor.cpp
    HTML/URLLength.cpp
    HTML/URLRewriting.cpp
    HTML/XFrameOptions.cpp
    Infra/Strings.cpp
    Loader/ContentBlocking.cpp
    Loader/DownloadFilename.cpp
    Loader/FileResponseHeaders.cpp
    Loader/LoaderConfigSnapshot.cpp
    Loader/SiteCompatibility.cpp
    MediaSession/MediaSessionState.cpp
    MimeSniff/MimeType.cpp
    MimeSniff/Resource.cpp
    Page/DragEvent.cpp
    Page/InputEvent.cpp
    Page/InputTrace.cpp
    Page/Screenshot.cpp
    Permissions/Permissions.cpp
    PermissionsPolicy/PermissionsPolicy.cpp
    PixelUnits.cpp
    ReferrerPolicy/ReferrerPolicy.cpp
    SecureContexts/AbstractOperations.cpp
    StorageAPI/StorageEndpoint.cpp
    StorageAPI/StorageKey.cpp
    UIEvents/PhysicalKey.cpp
    UpgradeInsecureRequests/InsecureRequestsPolicy.cpp
    WebDriver/BiDi.cpp
    WebDriver/Capabilities.cpp
    WebDriver/Client.cpp
    WebDriver/Error.cpp
    WebDriver/Input.cpp
    WebDriver/Network.cpp
    WebDriver/Proxy.cpp
    WebDriver/Response.cpp
    WebDriver/Screenshot.cpp
    WebDriver/TimeoutsConfiguration.cpp
    WebDriver/UserPrompt.cpp
    WebExtensions/MatchPatternSet.cpp
    WebView/AccessibilityNodeData.cpp
    WebAuthentication/AuthenticatorMessages.cpp
    WebView/ConsoleOutputBuffer.cpp
    WebView/HostDisplay.cpp
    WebView/Utilities.cpp
)

file(MAKE_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/CSS")
invoke_py_header_generator(
    "PseudoElement.h"
    "generate_libweb_css_pseudo_element.py"
    "${LADYBIRD_SOURCE_DIR}/Libraries/LibWeb/CSS/PseudoElements.json"
    "CSS/PseudoElement.h"
    arguments --enum-only -j "${LADYBIRD_SOURCE_DIR}/Libraries/LibWeb/CSS/PseudoElements.json"
    dependencies "${LADYBIRD_SOURCE_DIR}/Meta/Utils/utils.py"
)

invoke_py_generator(
    "PropertyList.cpp"
    "generate_libweb_css_property_id.py"
    "${LADYBIRD_SOURCE_DIR}/Libraries/LibWeb/CSS/Properties.json"
    "CSS/PropertyList.h"
    "CSS/PropertyList.cpp"
    arguments --property-list
              -j "${LADYBIRD_SOURCE_DIR}/Libraries/LibWeb/CSS/Properties.json"
              -e "${LADYBIRD_SOURCE_DIR}/Libraries/LibWeb/CSS/Enums.json"
              -g "${LADYBIRD_SOURCE_DIR}/Libraries/LibWeb/CSS/LogicalPropertyGroups.json"
    dependencies "${LADYBIRD_SOURCE_DIR}/Libraries/LibWeb/CSS/Enums.json"
                 "${LADYBIRD_SOURCE_DIR}/Libraries/LibWeb/CSS/LogicalPropertyGroups.json"
                 "${LADYBIRD_SOURCE_DIR}/Meta/Utils/utils.py"
)

compile_ipc(Clipboard/SystemClipboard.ipc Clipboard/SystemClipboardCodecs.h)
compile_ipc(ContentSecurityPolicy/Directives/SerializedDirective.ipc ContentSecurityPolicy/Directives/SerializedDirectiveCodecs.h)
compile_ipc(ContentSecurityPolicy/RemoteViolationDirective.ipc ContentSecurityPolicy/RemoteViolationDirectiveCodecs.h)
compile_ipc(ContentSecurityPolicy/SerializedPolicy.ipc ContentSecurityPolicy/SerializedPolicyCodecs.h)
compile_ipc(DOM/AncestorOrigins.ipc DOM/AncestorOriginsCodecs.h)
compile_ipc(Fetch/Engine/NetworkActivity.ipc Fetch/Engine/NetworkActivityCodecs.h)
compile_ipc(Gamepad/GamepadSnapshot.ipc Gamepad/GamepadSnapshotCodecs.h)
compile_ipc(HTML/ApplyHistoryStep.ipc HTML/ApplyHistoryStepCodecs.h)
compile_ipc(HTML/BroadcastChannelMessage.ipc HTML/BroadcastChannelMessageCodecs.h)
compile_ipc(HTML/CORSSettingAttribute.ipc HTML/CORSSettingAttributeCodecs.h)
compile_ipc(HTML/CrossProcessId.ipc HTML/CrossProcessIdCodecs.h)
compile_ipc(HTML/EmbedderPolicy.ipc HTML/EmbedderPolicyCodecs.h)
compile_ipc(HTML/FileFilter.ipc HTML/FileFilterCodecs.h)
compile_ipc(HTML/HistoryHandlingBehavior.ipc HTML/HistoryHandlingBehaviorCodecs.h)
compile_ipc(HTML/HistoryOperation.ipc HTML/HistoryOperationCodecs.h)
compile_ipc(HTML/NavigationParamsDescriptor.ipc HTML/NavigationParamsDescriptorCodecs.h)
compile_ipc(HTML/NavigationPopulationRequest.ipc HTML/NavigationPopulationRequestCodecs.h)
compile_ipc(HTML/NavigationSourceSnapshot.ipc HTML/NavigationSourceSnapshotCodecs.h)
compile_ipc(HTML/POSTResource.ipc HTML/POSTResourceCodecs.h)
compile_ipc(HTML/PostedMessageDescriptor.ipc HTML/PostedMessageDescriptorCodecs.h)
compile_ipc(HTML/PreparedNavigationDescriptor.ipc HTML/PreparedNavigationDescriptorCodecs.h)
compile_ipc(HTML/ReplicatedNavigableState.ipc HTML/ReplicatedNavigableStateCodecs.h)
compile_ipc(HTML/ResourceRequestSettings.ipc HTML/ResourceRequestSettingsCodecs.h)
compile_ipc(HTML/SameDocumentNavigationEntry.ipc HTML/SameDocumentNavigationEntryCodecs.h)
compile_ipc(HTML/Scripting/ScriptRegistryTypes.ipc HTML/Scripting/ScriptRegistryTypesCodecs.h)
compile_ipc(HTML/Scripting/SerializedEnvironmentSettingsObject.ipc HTML/Scripting/SerializedEnvironmentSettingsObjectCodecs.h)
compile_ipc(HTML/SelectItem.ipc HTML/SelectItemCodecs.h)
compile_ipc(HTML/SerializedPolicyContainer.ipc HTML/SerializedPolicyContainerCodecs.h)
compile_ipc(HTML/SessionHistoryEntryDescriptor.ipc HTML/SessionHistoryEntryDescriptorCodecs.h)
compile_ipc(HTML/SessionHistoryEntryIdentity.ipc HTML/SessionHistoryEntryIdentityCodecs.h)
compile_ipc(HTML/WebViewHints.ipc HTML/WebViewHintsCodecs.h)
compile_ipc(HTML/WorkerAgentTypes.ipc HTML/WorkerAgentTypesCodecs.h)
compile_ipc(MixedContent/ProhibitsMixedSecurityContexts.ipc MixedContent/ProhibitsMixedSecurityContextsCodecs.h)
compile_ipc(NotificationsAPI/NotificationData.ipc NotificationsAPI/NotificationDataCodecs.h)
compile_ipc(Page/AsyncScrollNodeStableID.ipc Page/AsyncScrollNodeStableIDCodecs.h)
compile_ipc(Page/InputEvent.ipc Page/InputEventCodecs.h)
compile_ipc(Page/InputRoutingDecision.ipc Page/InputRoutingDecisionCodecs.h)
compile_ipc(Page/InputTrace.ipc Page/InputTraceCodecs.h)
compile_ipc(Page/MediaContextMenu.ipc Page/MediaContextMenuCodecs.h)
compile_ipc(Page/SpellingError.ipc Page/SpellingErrorCodecs.h)
compile_ipc(Page/TextEditingCommand.ipc Page/TextEditingCommandCodecs.h)
compile_ipc(Page/TextReplacement.ipc Page/TextReplacementCodecs.h)
compile_ipc(Page/Translation.ipc Page/TranslationCodecs.h)
compile_ipc(Page/WritingSuggestion.ipc Page/WritingSuggestionCodecs.h)
compile_ipc(Permissions/Permissions.ipc Permissions/PermissionsCodecs.h)
compile_ipc(PermissionsPolicy/PermissionsPolicy.ipc PermissionsPolicy/PermissionsPolicyCodecs.h)
compile_ipc(PixelUnits.ipc PixelUnitsCodecs.h)
compile_ipc(ReferrerPolicy/ReferrerPolicy.ipc ReferrerPolicy/ReferrerPolicyCodecs.h)
compile_ipc(ServiceWorker/CacheStorageTypes.ipc ServiceWorker/CacheStorageTypesCodecs.h)
compile_ipc(ServiceWorker/ServiceWorkerTypes.ipc ServiceWorker/ServiceWorkerTypesCodecs.h)
compile_ipc(UIEvents/KeyCode.ipc UIEvents/KeyCodeCodecs.h)
compile_ipc(UIEvents/MouseButton.ipc UIEvents/MouseButtonCodecs.h)
compile_ipc(UpgradeInsecureRequests/InsecureRequestsPolicy.ipc UpgradeInsecureRequests/InsecureRequestsPolicyCodecs.h)
compile_ipc(WebAuthentication/AuthenticatorMessages.ipc WebAuthentication/AuthenticatorMessagesCodecs.h)
compile_ipc(WebView/AccessibilityNodeData.ipc WebView/AccessibilityNodeDataCodecs.h)
compile_ipc(WebView/Attribute.ipc WebView/AttributeCodecs.h)
compile_ipc(WebView/BrowsingBehavior.ipc WebView/BrowsingBehaviorCodecs.h)
compile_ipc(WebView/ConsoleOutput.ipc WebView/ConsoleOutputCodecs.h)
compile_ipc(WebView/DOMNodeProperties.ipc WebView/DOMNodePropertiesCodecs.h)
compile_ipc(WebView/Debugger.ipc WebView/DebuggerCodecs.h)
compile_ipc(WebView/DictionaryLookup.ipc WebView/DictionaryLookupCodecs.h)
compile_ipc(WebView/Geolocation.ipc WebView/GeolocationCodecs.h)
compile_ipc(WebView/Mutation.ipc WebView/MutationCodecs.h)
compile_ipc(WebDriver/BiDi.ipc WebDriver/BiDiCodecs.h)
compile_ipc(WebDriver/UserPrompt.ipc WebDriver/UserPromptCodecs.h)
compile_ipc(WebExtensions/ContentScripts.ipc WebExtensions/ContentScriptsCodecs.h)

# NB: The renderer, Hub and the ScreenCaptureServer share these types, which C++ only has from here. Only Rust speaks the
#     protocols between the renderer and the server, so only Rust generates them.
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/Libraries/LibScreenCapture)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Libraries/LibScreenCapture/ScreenCaptureTypes.ipc ${CMAKE_BINARY_DIR}/Libraries/LibScreenCapture/ScreenCaptureTypes.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Libraries/LibScreenCapture/DisplayCaptureRequest.ipc ${CMAKE_BINARY_DIR}/Libraries/LibScreenCapture/DisplayCaptureRequest.h)

# NB: The protocols between the UI process and the processes it hosts web content in only use LibWebCommon types, so
#     both sides generate their endpoints from here.
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/Services/WebContent)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/Services/WebDriver)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/WebContent/WebContentClient.ipc ${CMAKE_BINARY_DIR}/Services/WebContent/WebContentClientEndpoint.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/WebContent/WebContentServer.ipc ${CMAKE_BINARY_DIR}/Services/WebContent/WebContentServerEndpoint.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/WebContent/WebContentTestClient.ipc ${CMAKE_BINARY_DIR}/Services/WebContent/WebContentTestClientEndpoint.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/WebContent/WebContentTestServer.ipc ${CMAKE_BINARY_DIR}/Services/WebContent/WebContentTestServerEndpoint.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/WebDriver/WebDriverBrowserClient.ipc ${CMAKE_BINARY_DIR}/Services/WebDriver/WebDriverBrowserClientEndpoint.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/WebDriver/WebDriverBrowserServer.ipc ${CMAKE_BINARY_DIR}/Services/WebDriver/WebDriverBrowserServerEndpoint.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/WebContent/WebUIClient.ipc ${CMAKE_BINARY_DIR}/Services/WebContent/WebUIClientEndpoint.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/WebContent/WebUIServer.ipc ${CMAKE_BINARY_DIR}/Services/WebContent/WebUIServerEndpoint.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/WebContent/WebWorkerClient.ipc ${CMAKE_BINARY_DIR}/Services/WebContent/WebWorkerClientEndpoint.h)
compile_ipc(${LADYBIRD_SOURCE_DIR}/Services/WebContent/WebWorkerServer.ipc ${CMAKE_BINARY_DIR}/Services/WebContent/WebWorkerServerEndpoint.h)

set(GENERATED_SOURCES
    CSS/PropertyList.cpp
    CSS/PseudoElement.h
    ../LibScreenCapture/DisplayCaptureRequest.h
    ../LibScreenCapture/ScreenCaptureTypes.h
    ../../Services/WebContent/WebContentClientEndpoint.h
    ../../Services/WebContent/WebContentServerEndpoint.h
    ../../Services/WebContent/WebContentTestClientEndpoint.h
    ../../Services/WebContent/WebContentTestServerEndpoint.h
    ../../Services/WebDriver/WebDriverBrowserClientEndpoint.h
    ../../Services/WebDriver/WebDriverBrowserServerEndpoint.h
    ../../Services/WebContent/WebWorkerClientEndpoint.h
    ../../Services/WebContent/WebWorkerServerEndpoint.h
    ../../Services/WebContent/WebUIClientEndpoint.h
    ../../Services/WebContent/WebUIServerEndpoint.h
)

if (NOT APPLE AND NOT CMAKE_INSTALL_LIBEXECDIR STREQUAL "libexec")
    set_source_files_properties(WebView/Utilities.cpp PROPERTIES COMPILE_DEFINITIONS LADYBIRD_LIBEXECDIR="${CMAKE_INSTALL_LIBEXECDIR}")
endif()

ladybird_lib(LibWebCommon webcommon EXPLICIT_SYMBOL_EXPORT)
# NB: The enumerations of LibWeb's IDL modules are generated into LibWebCommon along with LibWeb's bindings.
add_dependencies(LibWebCommon generate_bindings)
# NB: The endpoints of WebContent use types of LibCompositing, which links LibWebCommon rather than the other way around.
add_dependencies(LibWebCommon generate_TypesCodecs.h)
target_link_libraries(LibWebCommon PRIVATE LibCore LibCrypto LibGfx LibHTTP LibIPC LibRequests LibTextCodec LibURL)

import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libwebcommon_rust FEATURES allocator FFI_HEADER RustFFI.h)
target_link_libraries(LibWebCommon PRIVATE libwebcommon_rust)
target_link_libraries(libwebcommon_rust INTERFACE LibUnicode LibRegex)
get_target_property(_libwebcommon_rust_lib libwebcommon_rust IMPORTED_LOCATION)
set_property(SOURCE Fetch/Infrastructure/DataURL.cpp Fetch/Infrastructure/HTTP/CORS.cpp HTML/NavigationPopulationRequest.cpp HTML/SandboxingFlagSet.cpp HTML/URLLength.cpp HighResolutionTime/Clocks.cpp IndexedDB/Backend.cpp Loader/DownloadFilename.cpp MimeSniff/MimeType.cpp MimeSniff/Resource.cpp ReferrerPolicy/ReferrerPolicy.cpp WebExtensions/MatchPatternSet.cpp APPEND PROPERTY OBJECT_DEPENDS ${_libwebcommon_rust_lib})
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME libwebcommon_rust)

if (ENABLE_INSTALL_HEADERS)
    install(FILES "${CMAKE_CURRENT_BINARY_DIR}/CSS/PropertyList.h" "${CMAKE_CURRENT_BINARY_DIR}/CSS/PseudoElement.h" DESTINATION "${CMAKE_INSTALL_INCLUDEDIR}/LibWebCommon/CSS")

    foreach(header ${GENERATED_SOURCES})
        if (NOT header MATCHES "^\\.\\./\\.\\./Services/.*\\.h$")
            continue()
        endif()

        get_filename_component(subdirectory ${header} DIRECTORY)
        string(REGEX REPLACE "^\\.\\./\\.\\./" "" subdirectory "${subdirectory}")

        install(FILES "${CMAKE_CURRENT_BINARY_DIR}/${header}" DESTINATION "${CMAKE_INSTALL_INCLUDEDIR}/${subdirectory}")
    endforeach()
endif()
