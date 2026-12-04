/*
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <LibJS/Forward.h>
#include <LibJS/Runtime/ErrorData.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/Scripting/Environments.h>

namespace Web::WebIDL {

// https://webidl.spec.whatwg.org/#idl-DOMException-error-names
// Same order as in the spec document, also matches the legacy codes order above.
// Omits QuotaExceededError as that has it's own DOMException derived interface.
#define ENUMERATE_DOM_EXCEPTION_ERROR_NAMES          \
    __ENUMERATE(IndexSizeError) /* Deprecated */     \
    __ENUMERATE(HierarchyRequestError)               \
    __ENUMERATE(WrongDocumentError)                  \
    __ENUMERATE(InvalidCharacterError)               \
    __ENUMERATE(NoModificationAllowedError)          \
    __ENUMERATE(NotFoundError)                       \
    __ENUMERATE(NotSupportedError)                   \
    __ENUMERATE(InUseAttributeError)                 \
    __ENUMERATE(InvalidStateError)                   \
    __ENUMERATE(SyntaxError)                         \
    __ENUMERATE(InvalidModificationError)            \
    __ENUMERATE(NamespaceError)                      \
    __ENUMERATE(InvalidAccessError) /* Deprecated */ \
    __ENUMERATE(TypeMismatchError)  /* Deprecated */ \
    __ENUMERATE(SecurityError)                       \
    __ENUMERATE(NetworkError)                        \
    __ENUMERATE(AbortError)                          \
    __ENUMERATE(URLMismatchError)                    \
    __ENUMERATE(TimeoutError)                        \
    __ENUMERATE(InvalidNodeTypeError)                \
    __ENUMERATE(DataCloneError)                      \
    __ENUMERATE(EncodingError)                       \
    __ENUMERATE(NotReadableError)                    \
    __ENUMERATE(UnknownError)                        \
    __ENUMERATE(ConstraintError)                     \
    __ENUMERATE(DataError)                           \
    __ENUMERATE(TransactionInactiveError)            \
    __ENUMERATE(ReadOnlyError)                       \
    __ENUMERATE(VersionError)                        \
    __ENUMERATE(OperationError)                      \
    __ENUMERATE(NotAllowedError)

// https://webidl.spec.whatwg.org/#idl-DOMException
// NB: The Rust bindings run its constructor and the getters of its attributes, see
//     Bindings/Rust/src/webidl/dom_exception.rs.
class WEB_API DOMException : public Bindings::GCAllocatedWrappable {
    WEB_WRAPPABLE(DOMException, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(DOMException);

public:
    static GC::Ref<DOMException> create(Utf16FlyString name, Utf16String const& message);

    virtual ~DOMException() override;

    Utf16FlyString const& name() const { return m_name; }
    Utf16FlyString const& message() const { return m_message; }

    JS::ErrorData& error_data() { return m_error_data->error_data(); }
    JS::ErrorData const& error_data() const { return m_error_data->error_data(); }

protected:
    DOMException(Utf16FlyString name, Utf16String const& message);

    virtual void visit_edges(GC::Cell::Visitor&) override;

    GC::Ref<JS::ErrorDataCell> m_error_data;
    Utf16FlyString m_name;
    Utf16FlyString m_message;
};

#define __ENUMERATE(ErrorName)                                                      \
    class ErrorName final {                                                         \
    public:                                                                         \
        static GC::Ref<DOMException> create(Utf16String const& message)             \
        {                                                                           \
            return DOMException::create(#ErrorName##_utf16_fly_string, message);    \
        }                                                                           \
        static GC::Ref<DOMException> create(JS::Realm&, Utf16String const& message) \
        {                                                                           \
            return DOMException::create(#ErrorName##_utf16_fly_string, message);    \
        }                                                                           \
    };
ENUMERATE_DOM_EXCEPTION_ERROR_NAMES
#undef __ENUMERATE

}

namespace Web {

WEB_API JS::Completion throw_completion(JS::Realm&, GC::Ref<WebIDL::DOMException> exception);

}

namespace Web::Bindings {

struct DOMExceptionReportDetails {
    String name;
    String message;
};

WEB_API WebIDL::DOMException* dom_exception_from_object(JS::Object&);
WEB_API Optional<DOMExceptionReportDetails> dom_exception_report_details(JS::Object&);

}

namespace AK {

template<>
struct Formatter<Web::WebIDL::DOMException> : Formatter<FormatString> {
    ErrorOr<void> format(FormatBuilder& builder, Web::WebIDL::DOMException const& exception)
    {
        return Formatter<FormatString>::format(builder, "[{}]: {}"sv, exception.name(), exception.message());
    }
};

}
