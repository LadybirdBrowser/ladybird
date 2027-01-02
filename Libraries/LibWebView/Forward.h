/*
 * Copyright (c) 2022, The SerenityOS developers
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/DistinctNumeric.h>
#include <AK/Platform.h>
#include <AK/Traits.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Forward.h>
#include <LibWebView/Export.h>

namespace WebView {

using ExtensionAPIReply = IPC::Reply<Optional<String>, Optional<String>>;

class Application;
class ApplyHistoryStep;
class AudioServerControlClient;
class CameraServerControlClient;
class Autocomplete;
class AutocompleteService;
class BlobURLStore;
struct BookmarkChange;
struct BookmarkItem;
class BookmarkStore;
class BrowsingSession;
class CanonicalBrowsingContext;
class CanonicalBrowsingContextGroup;
class CanonicalDocument;
class CanonicalDocumentState;
class CanonicalEnvironmentSettingsObject;
class CanonicalWindowEnvironmentSettingsObject;
class CanonicalWorkerEnvironmentSettingsObject;
class CanonicalSessionHistoryEntry;
class CanonicalNavigable;
struct CanonicalNavigableContainer;
class CanonicalNavigation;
class CanonicalSimilarOriginWindowAgent;
class CanonicalTraversable;
class CanonicalWindow;
class CaptureAuthorizer;
class CompositorClient;
class CompositorPresentationClient;
class CookieJar;
class DefaultBrowser;
class DisplayCaptureManager;
class DownloadStore;
class Extension;
class ExtensionBackgroundPage;
class ExtensionPopup;
class ExtensionRegistry;
class ExtensionSidebar;
class ExtensionsUI;
struct ExtensionInstallPrompt;
struct ExtensionPermissionPrompt;
struct ExtensionTabsAction;
class ExternalURLHandler;
class FaviconStore;
class FetchController;
class FileSystemStore;
class HelperOutputRelay;
class HistoryStore;
class HSTSStore;
class ImageDecoderControlClient;
class ImageDecoderManager;
class IndexedDBStore;
class NavigationLoader;
class NavigationParamsCreation;
class NetworkLoader;
class PageCoverHold;
class NotificationBackend;
class NotificationManager;
class PageHost;
class PageKeeper;
class PageTranslation;
class PartitionedRequestServerClient;
class PictureInPictureManager;
class RecordingNotificationBackend;
class PictureInPictureWindow;
class ProcessManager;
class RequestServerInstance;
class RequestServerManager;
class RequestServerSiteBindings;
class ScreenCaptureServerControlClient;
class ServiceWorkerCacheStore;
class ServiceWorkerRegistry;
class ServiceWorkerStore;
class FetchController;
class PermissionManager;
class Settings;
class CertificateUI;
class SettingsUI;
class SpellChecker;
class Translator;
class StorageJar;
class TabDiscarder;
class SystemProbeClient;
class TraversableSessionHistory;
class UpdateChecker;
class VideoDecoderServerControlClient;
class ViewImplementation;
class WebContentClient;
class WebContentTestClient;
class WebDriverBrowserConnection;
class WebLockRegistry;
class WebWorkerClient;
class WebUI;

struct BrowserOptions;
struct NavigationFrame;
struct NavigationParams;
struct NavigationPopulationResult;
struct NavigationToRetry;
struct PageOptions;
struct ChangingNavigable;
struct CookieStorageKey;
struct DisplayCaptureChoice;
struct HistoryEntry;
struct HistoryOperation;
struct SavedPage;
struct SearchEngine;
struct UpdateCheckResult;
struct WebContentOptions;
class WebContentPage;

enum class AllowPOST : u8;
enum class GiveWrongKeyForTesting : u8;
enum class IsPrivate : u8;
enum class MayReadLocalFile : u8;
enum class ProfileOwnership : u8;
enum class ShowPendingURL : u8;
enum class StartedInBrowserUI : u8;
enum class UpdateCheckTrigger : u8;
enum class UpdateDownloadResult : u8;

// Names a page, worker or navigation that loads the files of extensions. An ID is never given out twice, so that one of
// a requester that is gone never names a newer one.
AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, ResourceRequesterID);
WEBVIEW_API ResourceRequesterID next_resource_requester_id();

}

namespace AK {

template<>
struct Traits<WebView::CookieStorageKey>;

}
