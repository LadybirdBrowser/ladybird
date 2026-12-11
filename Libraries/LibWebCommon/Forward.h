/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/DistinctNumeric.h>
#include <AK/Types.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Export.h>

namespace Web {

class CSSPixels;

enum class NavigationTarget : u8;
enum class ScrollGesturePhase : u8;
enum class WheelDeltaPrecision : u8;

struct InitiatorSourceSnapshot;
struct KeyEvent;
struct LoaderConfig;
struct LoaderConfigSnapshot;
struct MouseEvent;
struct PinchEvent;

AK_TYPEDEF_DISTINCT_NUMERIC_GENERAL(i64, UniqueNodeID, Comparison, Increment, CastToUnderlying);

}

namespace Web::Bindings {

enum class NavigationType : u8;
enum class RequestCredentials : u8;
enum class WorkerType : u8;

}

namespace Web::Clipboard {

struct SystemClipboardItem;
struct SystemClipboardRepresentation;

}

namespace Web::ContentSecurityPolicy {

struct SerializedPolicy;

}

namespace Web::ContentSecurityPolicy::Directives {

struct SerializedDirective;

}

namespace Web::CSS {

struct StyleSheetIdentifier;

}

namespace Web::Fetch::Infrastructure {

struct ConnectionTimingInfo;

}

namespace Web::FileAPI {

class FileGrant;
class FileGrantReleaser;

}

namespace Web::HTML {

enum class AllowMultipleFiles;
struct BroadcastChannelMessage;
struct EmbedderPolicy;
class EnvironmentId;
enum class HistoryStepResult;
struct MessageDescriptor;
struct NavigationPopulation;
struct NavigationPopulationRequest;
struct NavigationStartRequest;
struct OpenerPolicy;
struct OpenerPolicyEnforcementResult;
struct POSTResource;
struct PostedBroadcastChannelMessage;
struct PostedMessageDescriptor;
struct PreparedNavigationDescriptor;
struct ReplicatedContainerState;
enum class ResponseBodyAdopted : bool;
enum class SandboxingFlagSet : u32;
class SelectedFile;
struct GrantedFile;
struct SerializedPolicyContainer;
struct SerializedTransferRecord;
struct SessionHistoryEntryDescriptor;
struct TargetSnapshotParams;
class TransferDataEncoder;

}

namespace Web::MimeSniff {

class MimeType;

}

namespace Web::ReferrerPolicy {

enum class ReferrerPolicy;

}

namespace Web::StorageAPI {

struct StorageEndpoint;

}

namespace WebView {

struct AccessibilityNodeData;
struct AccessibilityTreeDelta;
struct Attribute;
struct ConsoleOutput;
struct DOMNodeProperties;
struct DebuggerBinding;
struct DebuggerBreakpointLocation;
struct DebuggerBreakpointOptions;
struct DebuggerConfiguration;
struct DebuggerEnvironment;
struct DebuggerEvaluationResult;
struct DebuggerFrame;
struct DebuggerLocation;
struct DebuggerObjectProperties;
struct DebuggerPause;
struct DebuggerProperty;
struct DebuggerSourcePosition;
struct DebuggerValue;
struct DictionaryLookup;
struct DictionaryLookupTextStyle;
struct Mutation;

}

// NB: These enums are complete types here, so a file can encode one without seeing the header that defines it. Their
//     generated codecs are declared here as well, so that such a file uses them and not LibIPC's codec for any enum.
namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::ScrollGesturePhase const&);

template<>
WEBCOMMON_API ErrorOr<Web::ScrollGesturePhase> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::WheelDeltaPrecision const&);

template<>
WEBCOMMON_API ErrorOr<Web::WheelDeltaPrecision> decode(Decoder&);

}
