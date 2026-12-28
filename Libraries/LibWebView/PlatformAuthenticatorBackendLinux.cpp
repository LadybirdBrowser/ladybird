/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AtomicRefCounted.h>
#include <AK/Base64.h>
#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/Memory.h>
#include <AK/ScopeGuard.h>
#include <AK/Time.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibThreading/Thread.h>
#include <LibUnicode/Normalize.h>
#include <LibWebView/Application.h>
#include <LibWebView/PlatformAuthenticatorBackend.h>
#include <RustFFI.h>

#include <dbus/dbus.h>

namespace WebView {

// The passkeys of the browser are items of the default collection of the Secret Service, which is the keyring of the
// user, https://specifications.freedesktop.org/secret-service-spec/latest/
// Each item has the schema below and the base64url encoding of the credential id as its attributes, and the rest of
// the credential as its secret.
//
// Linux has nothing that verifies the user of the device for a program without help from the administrator, so the
// user has a PIN for the passkeys of the browser. The private key of each passkey is encrypted with the key of a vault
// that only the PIN opens (Libraries/LibWebView/Rust/src/passkey_vault.rs), and the record of that vault is one more
// item of the keyring. A PIN that opens the vault is how the user is verified.
// FIXME: Keep each private key where the browser process cannot read its bytes, such as in the TPM of the machine.
static constexpr auto secrets_bus_name = "org.freedesktop.secrets";
static constexpr auto secrets_path = "/org/freedesktop/secrets";
static constexpr auto secrets_service_interface = "org.freedesktop.Secret.Service";
static constexpr auto secrets_collection_interface = "org.freedesktop.Secret.Collection";
static constexpr auto secrets_item_interface = "org.freedesktop.Secret.Item";
static constexpr auto secrets_prompt_interface = "org.freedesktop.Secret.Prompt";
static constexpr auto schema_attribute = "xdg:schema";
static constexpr auto schema_name = "org.ladybird.Passkey";
static constexpr auto credential_id_attribute = "credential-id";
static constexpr auto pin_schema_name = "org.ladybird.PasskeyPin";
static constexpr auto credential_content_type = "application/json";
static constexpr auto pin_record_content_type = "application/octet-stream";

// NB: The prompt of the browser takes a PIN that the vault takes, and no shorter one.
static_assert(shortest_browser_pin == FFI::SHORTEST_PIN);

// NB: These calls block the event loop, so a service that does not answer must not hold it for long. Only the wait
//     for the user to unlock the keyring is on a thread of its own, see open_storage().
static constexpr auto blocking_call_timeout = AK::Duration::from_seconds(5);
// How long a request waits for the user to unlock the keyring. The prompt of the keyring can stay open for longer.
static constexpr auto keyring_prompt_timeout = AK::Duration::from_seconds(120);
// How long the keyring is not asked to unlock again after it stayed locked, so that a page that asks again and again
// does not put one prompt after the other in front of the user.
static constexpr auto locked_answer_lifetime = AK::Duration::from_seconds(10);
// How long the answer that the user cannot be verified holds, so that a page that asks often costs no calls.
static constexpr auto unavailable_answer_lifetime = AK::Duration::from_seconds(5);

namespace {

class Message {
    AK_MAKE_NONCOPYABLE(Message);

public:
    Message() = default;
    explicit Message(DBusMessage* message)
        : m_message(message)
    {
    }
    Message(Message&& other)
        : m_message(exchange(other.m_message, nullptr))
    {
    }
    Message& operator=(Message&& other)
    {
        if (this != &other) {
            if (m_message)
                dbus_message_unref(m_message);
            m_message = exchange(other.m_message, nullptr);
        }
        return *this;
    }
    ~Message()
    {
        if (m_message)
            dbus_message_unref(m_message);
    }

    static Message method_call(char const* bus_name, char const* path, char const* interface, char const* method)
    {
        auto* message = dbus_message_new_method_call(bus_name, path, interface, method);
        VERIFY(message);
        return Message { message };
    }

    explicit operator bool() const { return m_message; }
    DBusMessage* ptr() const { return m_message; }

private:
    DBusMessage* m_message { nullptr };
};

void append_string(DBusMessageIter& iterator, char const* string)
{
    VERIFY(dbus_message_iter_append_basic(&iterator, DBUS_TYPE_STRING, &string));
}

void append_object_path(DBusMessageIter& iterator, char const* path)
{
    VERIFY(dbus_message_iter_append_basic(&iterator, DBUS_TYPE_OBJECT_PATH, &path));
}

void append_bytes(DBusMessageIter& iterator, ReadonlyBytes bytes)
{
    DBusMessageIter array;
    VERIFY(dbus_message_iter_open_container(&iterator, DBUS_TYPE_ARRAY, DBUS_TYPE_BYTE_AS_STRING, &array));
    auto const* data = bytes.data();
    VERIFY(dbus_message_iter_append_fixed_array(&array, DBUS_TYPE_BYTE, &data, static_cast<int>(bytes.size())));
    VERIFY(dbus_message_iter_close_container(&iterator, &array));
}

// Appends a secret, which is its session, the parameters of its encoding, its value and its content type.
void append_secret(DBusMessageIter& iterator, char const* session, ReadonlyBytes value, char const* content_type)
{
    DBusMessageIter secret;
    VERIFY(dbus_message_iter_open_container(&iterator, DBUS_TYPE_STRUCT, nullptr, &secret));
    append_object_path(secret, session);
    append_bytes(secret, {});
    append_bytes(secret, value);
    append_string(secret, content_type);
    VERIFY(dbus_message_iter_close_container(&iterator, &secret));
}

// Appends one entry of a dictionary of strings.
void append_string_entry(DBusMessageIter& dictionary, char const* key, char const* value)
{
    DBusMessageIter entry;
    VERIFY(dbus_message_iter_open_container(&dictionary, DBUS_TYPE_DICT_ENTRY, nullptr, &entry));
    append_string(entry, key);
    append_string(entry, value);
    VERIFY(dbus_message_iter_close_container(&dictionary, &entry));
}

// Appends the attributes that tell the items of a schema of the browser from the other items of the keyring, and one
// passkey from the others when there is a credential id.
void append_attributes(DBusMessageIter& iterator, char const* schema, Optional<StringView> encoded_credential_id)
{
    DBusMessageIter dictionary;
    VERIFY(dbus_message_iter_open_container(&iterator, DBUS_TYPE_ARRAY, "{ss}", &dictionary));
    append_string_entry(dictionary, schema_attribute, schema);
    if (encoded_credential_id.has_value())
        append_string_entry(dictionary, credential_id_attribute, ByteString { *encoded_credential_id }.characters());
    VERIFY(dbus_message_iter_close_container(&iterator, &dictionary));
}

// The object path that the iterator is at, when it is at one.
Optional<ByteString> object_path_at(DBusMessageIter& iterator)
{
    if (dbus_message_iter_get_arg_type(&iterator) != DBUS_TYPE_OBJECT_PATH)
        return {};
    char const* path = nullptr;
    dbus_message_iter_get_basic(&iterator, &path);
    return ByteString { path };
}

// The object paths of the array that the iterator is at.
Optional<Vector<ByteString>> object_paths_at(DBusMessageIter& iterator)
{
    if (dbus_message_iter_get_arg_type(&iterator) != DBUS_TYPE_ARRAY || dbus_message_iter_get_element_type(&iterator) != DBUS_TYPE_OBJECT_PATH)
        return {};
    Vector<ByteString> paths;
    DBusMessageIter array;
    dbus_message_iter_recurse(&iterator, &array);
    for (auto path = object_path_at(array); path.has_value(); path = object_path_at(array)) {
        paths.append(path.release_value());
        dbus_message_iter_next(&array);
    }
    return paths;
}

// NB: The Secret Service says "/" where it has no object to name.
bool is_no_object(StringView path)
{
    return path == "/"sv;
}

// A connection to the Secret Service with a session of it, for the calls of one operation. The calls share one time
// limit, except where the operation waits for the user.
// NB: A session dies with the daemon that opened it, so no operation trusts the session of an earlier one.
class SecretService {
    AK_MAKE_NONCOPYABLE(SecretService);
    AK_MAKE_NONMOVABLE(SecretService);

public:
    SecretService() = default;

    ~SecretService()
    {
        if (!m_connection)
            return;
        dbus_connection_close(m_connection);
        dbus_connection_unref(m_connection);
    }

    // Whether the service can ask the user for the password of a keyring that is locked, which holds the caller for as
    // long as the user takes.
    enum class MayAskUser : u8 {
        No,
        Yes,
    };

    // Opens the session and the default collection. A collection that is locked and that the service does not unlock
    // without the user is not open.
    bool open(MayAskUser may_ask_user = MayAskUser::No)
    {
        if (!find_collection())
            return false;
        // NB: The user answers in their own time, so each call then has its own time limit.
        if (may_ask_user == MayAskUser::Yes)
            m_deadline = {};
        return open_session() && unlock_collection(may_ask_user);
    }

    // Finds the default collection, which can be locked. The service then tells which items the collection has, and
    // nothing of what is in them.
    bool find_collection()
    {
        return connect() && find_default_collection();
    }

    // Whether the service runs, or the session bus can start it, and it has a default collection.
    bool is_usable()
    {
        return connect() && is_running_or_starts() && find_default_collection();
    }

    char const* session() const { return m_session.characters(); }
    char const* collection() const { return m_collection.characters(); }

    // Makes the call, and gives the name of the error to the caller that asks for it when the call fails.
    Message call(Message const& message, Optional<ByteString&> error_name = {}, Optional<int> timeout_in_milliseconds = {})
    {
        auto timeout = blocking_call_timeout;
        if (m_deadline.has_value())
            timeout = max(*m_deadline - MonotonicTime::now(), AK::Duration::from_milliseconds(1));
        DBusError error;
        dbus_error_init(&error);
        auto* reply = dbus_connection_send_with_reply_and_block(m_connection, message.ptr(), timeout_in_milliseconds.value_or(static_cast<int>(timeout.to_milliseconds())), &error);
        if (!reply) {
            warnln("Passkeys: The D-Bus call {} failed: {}", dbus_message_get_member(message.ptr()), error.message ? error.message : "unknown error");
            if (error_name.has_value())
                *error_name = error.name ? error.name : "";
            dbus_error_free(&error);
        }
        return Message { reply };
    }

    // The items of the collection that have the schema, or the one of them of the credential id.
    Optional<Vector<ByteString>> search_items(char const* schema, Optional<StringView> encoded_credential_id)
    {
        auto message = Message::method_call(secrets_bus_name, collection(), secrets_collection_interface, "SearchItems");
        DBusMessageIter arguments;
        dbus_message_iter_init_append(message.ptr(), &arguments);
        append_attributes(arguments, schema, encoded_credential_id);
        auto reply = call(message);
        DBusMessageIter results;
        if (!reply || !dbus_message_iter_init(reply.ptr(), &results))
            return {};
        return object_paths_at(results);
    }

    // Makes an item of the schema with the secret, in the place of the one that has the same attributes, if any.
    bool create_item(char const* schema, Optional<StringView> encoded_credential_id, ByteString const& label, ReadonlyBytes secret_value, char const* content_type)
    {
        // NB: libdbus ends the process over a string that is not UTF-8. The label can have the name of a user in it,
        //     which comes from a page and can have a lone surrogate.
        auto valid_label = String::from_utf8_with_replacement_character(label.view(), String::WithBOMHandling::No).to_byte_string();

        auto message = Message::method_call(secrets_bus_name, collection(), secrets_collection_interface, "CreateItem");
        DBusMessageIter arguments;
        dbus_message_iter_init_append(message.ptr(), &arguments);

        DBusMessageIter properties;
        VERIFY(dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &properties));
        {
            DBusMessageIter entry;
            DBusMessageIter variant;
            VERIFY(dbus_message_iter_open_container(&properties, DBUS_TYPE_DICT_ENTRY, nullptr, &entry));
            append_string(entry, "org.freedesktop.Secret.Item.Label");
            VERIFY(dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, DBUS_TYPE_STRING_AS_STRING, &variant));
            append_string(variant, valid_label.characters());
            VERIFY(dbus_message_iter_close_container(&entry, &variant));
            VERIFY(dbus_message_iter_close_container(&properties, &entry));

            VERIFY(dbus_message_iter_open_container(&properties, DBUS_TYPE_DICT_ENTRY, nullptr, &entry));
            append_string(entry, "org.freedesktop.Secret.Item.Attributes");
            VERIFY(dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, "a{ss}", &variant));
            append_attributes(variant, schema, encoded_credential_id);
            VERIFY(dbus_message_iter_close_container(&entry, &variant));
            VERIFY(dbus_message_iter_close_container(&properties, &entry));
        }
        VERIFY(dbus_message_iter_close_container(&arguments, &properties));

        append_secret(arguments, session(), secret_value, content_type);

        dbus_bool_t replace = TRUE;
        VERIFY(dbus_message_iter_append_basic(&arguments, DBUS_TYPE_BOOLEAN, &replace));

        auto reply = call(message);
        DBusMessageIter results;
        if (!reply || !dbus_message_iter_init(reply.ptr(), &results))
            return false;
        // NB: The keyring is unlocked, so the service has no reason to make the item later, after a prompt.
        auto item = object_path_at(results);
        return item.has_value() && !is_no_object(*item);
    }

    // Whether the error of a call to an object says that the object is not there.
    // NB: The specification names its own error for this. gnome-keyring-daemon answers a call to an item that is gone
    //     as GDBus does, with an unknown method.
    static bool is_no_such_object_error(StringView error_name)
    {
        return error_name.is_one_of("org.freedesktop.Secret.Error.NoSuchObject"sv, DBUS_ERROR_UNKNOWN_OBJECT ""sv, DBUS_ERROR_UNKNOWN_METHOD ""sv);
    }

    // What a write to an item came to.
    enum class ItemWrite : u8 {
        Written,
        // The keyring has no such item, such as one that the user removed there.
        Gone,
        Failed,
    };

    // Gives the item that the keyring has the secret, and makes no item.
    // NB: The call names no prompt. The service asks the user only to unlock a keyring, and this one is unlocked.
    ItemWrite write_item(ByteString const& item, ReadonlyBytes secret_value, char const* content_type)
    {
        ByteString error_name;
        auto set_secret = Message::method_call(secrets_bus_name, item.characters(), secrets_item_interface, "SetSecret");
        DBusMessageIter arguments;
        dbus_message_iter_init_append(set_secret.ptr(), &arguments);
        append_secret(arguments, session(), secret_value, content_type);
        if (!call(set_secret, error_name))
            return is_no_such_object_error(error_name) ? ItemWrite::Gone : ItemWrite::Failed;

        // NB: The attributes and the label of a passkey come from its credential id, its Relying Party and the name
        //     of its user. An update changes none of them.
        return ItemWrite::Written;
    }

    // The secrets of the items, with the item of each.
    struct ItemSecret {
        ByteString item;
        ByteBuffer value;
    };
    Optional<Vector<ItemSecret>> secrets_of(Vector<ByteString> const& items)
    {
        Vector<ItemSecret> item_secrets;
        if (items.is_empty())
            return item_secrets;
        auto message = Message::method_call(secrets_bus_name, secrets_path, secrets_service_interface, "GetSecrets");
        DBusMessageIter arguments;
        dbus_message_iter_init_append(message.ptr(), &arguments);
        DBusMessageIter item_paths;
        VERIFY(dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, DBUS_TYPE_OBJECT_PATH_AS_STRING, &item_paths));
        for (auto const& item : items)
            append_object_path(item_paths, item.characters());
        VERIFY(dbus_message_iter_close_container(&arguments, &item_paths));
        append_object_path(arguments, session());

        auto reply = call(message);
        DBusMessageIter results;
        if (!reply || !dbus_message_iter_init(reply.ptr(), &results) || !dbus_message_has_signature(reply.ptr(), "a{o(oayays)}"))
            return {};
        DBusMessageIter secrets;
        dbus_message_iter_recurse(&results, &secrets);
        for (; dbus_message_iter_get_arg_type(&secrets) == DBUS_TYPE_DICT_ENTRY; dbus_message_iter_next(&secrets)) {
            DBusMessageIter entry;
            dbus_message_iter_recurse(&secrets, &entry);
            auto item = object_path_at(entry);
            dbus_message_iter_next(&entry);
            // NB: The value is the third part of a secret.
            DBusMessageIter secret;
            dbus_message_iter_recurse(&entry, &secret);
            dbus_message_iter_next(&secret);
            dbus_message_iter_next(&secret);
            DBusMessageIter value;
            dbus_message_iter_recurse(&secret, &value);
            u8 const* data = nullptr;
            int size = 0;
            dbus_message_iter_get_fixed_array(&value, &data, &size);
            item_secrets.append({ item.release_value(), MUST(ByteBuffer::copy(data, static_cast<size_t>(size))) });
        }
        return item_secrets;
    }

    // Shows the prompt that a call gave, and waits for the user to answer it. No prompt is an answer too.
    // NB: The service is never told to take back a prompt that the user did not answer. gnome-keyring-daemon 50.0
    //     ends with a failed assertion when it gets that call while the prompt of an unlock is with the user, also
    //     when that is the prompt of another program. The service drops a prompt that nobody showed when the
    //     connection goes away. A prompt that is with the user stays there until the user answers it.
    bool complete_prompt(StringView prompt)
    {
        if (is_no_object(prompt))
            return true;
        ByteString prompt_path { prompt };
        auto match_rule = ByteString::formatted("type='signal',interface='{}',member='Completed',path='{}'", secrets_prompt_interface, prompt_path);
        dbus_bus_add_match(m_connection, match_rule.characters(), nullptr);
        auto owner_match_rule = ByteString::formatted("type='signal',sender='{}',interface='{}',member='NameOwnerChanged'", DBUS_SERVICE_DBUS, DBUS_INTERFACE_DBUS);
        dbus_bus_add_match(m_connection, owner_match_rule.characters(), nullptr);

        auto message = Message::method_call(secrets_bus_name, prompt_path.characters(), secrets_prompt_interface, "Prompt");
        DBusMessageIter arguments;
        dbus_message_iter_init_append(message.ptr(), &arguments);
        // NB: This is the ID of the window that the prompt belongs to. The backend knows no window.
        append_string(arguments, "");
        // NB: A service that takes long can still show the prompt.
        auto reply = call(message, {}, DBUS_TIMEOUT_INFINITE);
        if (!reply)
            return false;
        // NB: Every program on the bus can send a signal that names this prompt. The answer of the user is the signal
        //     of the service that took the call.
        auto const* sender = dbus_message_get_sender(reply.ptr());
        if (!sender)
            return false;
        ByteString service_name { sender };

        // NB: This holds the caller for as long as the prompt is open. The prompt is a window of the keyring, which does
        //     not need the event loop of the browser.
        do {
            while (auto signal = Message { dbus_connection_pop_message(m_connection) }) {
                if (is_disconnect_of(signal, service_name))
                    return false;
                if (!dbus_message_is_signal(signal.ptr(), secrets_prompt_interface, "Completed") || !dbus_message_has_path(signal.ptr(), prompt_path.characters()) || !dbus_message_has_sender(signal.ptr(), service_name.characters()))
                    continue;
                DBusMessageIter results;
                dbus_bool_t was_dismissed = TRUE;
                if (dbus_message_iter_init(signal.ptr(), &results) && dbus_message_iter_get_arg_type(&results) == DBUS_TYPE_BOOLEAN)
                    dbus_message_iter_get_basic(&results, &was_dismissed);
                return !was_dismissed;
            }
        } while (dbus_connection_read_write(m_connection, -1));
        return false;
    }

private:
    // Whether the bus says that the connection with the unique name is gone.
    static bool is_disconnect_of(Message const& signal, ByteString const& unique_name)
    {
        if (!dbus_message_is_signal(signal.ptr(), DBUS_INTERFACE_DBUS, "NameOwnerChanged") || !dbus_message_has_sender(signal.ptr(), DBUS_SERVICE_DBUS))
            return false;
        char const* name = nullptr;
        char const* old_owner = nullptr;
        char const* new_owner = nullptr;
        if (!dbus_message_get_args(signal.ptr(), nullptr, DBUS_TYPE_STRING, &name, DBUS_TYPE_STRING, &old_owner, DBUS_TYPE_STRING, &new_owner, DBUS_TYPE_INVALID))
            return false;
        return unique_name == name && *new_owner == '\0';
    }

    bool connect()
    {
        m_connection = dbus_bus_get_private(DBUS_BUS_SESSION, nullptr);
        if (!m_connection)
            return false;
        dbus_connection_set_exit_on_disconnect(m_connection, FALSE);
        m_deadline = MonotonicTime::now() + blocking_call_timeout;
        return true;
    }

    bool is_running_or_starts()
    {
        // NB: The bus starts only a service that it has a file for, and says of any other that it does not know it,
        //     also when that service runs. A service that the session started, such as a password manager, is one.
        //     dbus_bus_name_has_owner() and dbus_bus_start_service_by_name() take no time limit.
        auto name_has_owner = Message::method_call(DBUS_SERVICE_DBUS, DBUS_PATH_DBUS, DBUS_INTERFACE_DBUS, "NameHasOwner");
        DBusMessageIter arguments;
        dbus_message_iter_init_append(name_has_owner.ptr(), &arguments);
        append_string(arguments, secrets_bus_name);
        auto reply = call(name_has_owner);
        DBusMessageIter results;
        dbus_bool_t has_owner = FALSE;
        if (reply && dbus_message_iter_init(reply.ptr(), &results) && dbus_message_iter_get_arg_type(&results) == DBUS_TYPE_BOOLEAN)
            dbus_message_iter_get_basic(&results, &has_owner);
        if (has_owner)
            return true;

        auto start_service = Message::method_call(DBUS_SERVICE_DBUS, DBUS_PATH_DBUS, DBUS_INTERFACE_DBUS, "StartServiceByName");
        dbus_message_iter_init_append(start_service.ptr(), &arguments);
        append_string(arguments, secrets_bus_name);
        dbus_uint32_t flags = 0;
        VERIFY(dbus_message_iter_append_basic(&arguments, DBUS_TYPE_UINT32, &flags));
        return static_cast<bool>(call(start_service));
    }

    bool open_session()
    {
        auto message = Message::method_call(secrets_bus_name, secrets_path, secrets_service_interface, "OpenSession");
        DBusMessageIter arguments;
        dbus_message_iter_init_append(message.ptr(), &arguments);
        // NB: The secrets go over the session bus as they are. The bus is a socket of the user, and a program that
        //     can listen on it can ask the keyring for the secrets as well.
        append_string(arguments, "plain");
        DBusMessageIter variant;
        VERIFY(dbus_message_iter_open_container(&arguments, DBUS_TYPE_VARIANT, DBUS_TYPE_STRING_AS_STRING, &variant));
        append_string(variant, "");
        VERIFY(dbus_message_iter_close_container(&arguments, &variant));

        auto reply = call(message);
        DBusMessageIter results;
        if (!reply || !dbus_message_iter_init(reply.ptr(), &results) || !dbus_message_iter_next(&results))
            return false;
        auto session = object_path_at(results);
        if (!session.has_value())
            return false;
        m_session = session.release_value();
        return true;
    }

    bool find_default_collection()
    {
        auto message = Message::method_call(secrets_bus_name, secrets_path, secrets_service_interface, "ReadAlias");
        DBusMessageIter arguments;
        dbus_message_iter_init_append(message.ptr(), &arguments);
        append_string(arguments, "default");
        auto reply = call(message);
        DBusMessageIter results;
        if (!reply || !dbus_message_iter_init(reply.ptr(), &results))
            return false;
        auto collection = object_path_at(results);
        if (!collection.has_value() || is_no_object(*collection)) {
            warnln("Passkeys: The Secret Service has no default keyring to keep passkeys in");
            return false;
        }
        m_collection = collection.release_value();
        return true;
    }

    bool unlock_collection(MayAskUser may_ask_user)
    {
        auto message = Message::method_call(secrets_bus_name, secrets_path, secrets_service_interface, "Unlock");
        DBusMessageIter arguments;
        dbus_message_iter_init_append(message.ptr(), &arguments);
        DBusMessageIter objects;
        VERIFY(dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, DBUS_TYPE_OBJECT_PATH_AS_STRING, &objects));
        append_object_path(objects, collection());
        VERIFY(dbus_message_iter_close_container(&arguments, &objects));

        auto reply = call(message);
        DBusMessageIter results;
        if (!reply || !dbus_message_iter_init(reply.ptr(), &results))
            return false;
        auto unlocked = object_paths_at(results);
        if (!unlocked.has_value() || !dbus_message_iter_next(&results))
            return false;
        // NB: The service names a prompt when it has to ask for the password of a keyring that is locked.
        if (unlocked->contains_slow(m_collection))
            return true;
        auto prompt = object_path_at(results);
        if (!prompt.has_value() || is_no_object(*prompt))
            return false;
        return may_ask_user == MayAskUser::Yes && complete_prompt(*prompt);
    }

    DBusConnection* m_connection { nullptr };
    Optional<MonotonicTime> m_deadline;
    ByteString m_session;
    ByteString m_collection;
};

}

class PlatformAuthenticatorBackendLinux final : public PlatformAuthenticatorBackend {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual ~PlatformAuthenticatorBackendLinux() override
    {
        // NB: The thread that unlocks the keyring can still wait for the user, and then answers nobody.
        m_keyring_unlock->waiting.clear();
    }

    virtual bool can_verify_user() override
    {
        // NB: The user can always choose a PIN, so all that the backend needs is a keyring.
        if (m_has_keyring)
            return true;
        if (m_unavailable_until.has_value() && MonotonicTime::now() < *m_unavailable_until)
            return false;
        m_has_keyring = SecretService {}.is_usable();
        // NB: The answer holds from when it came, because the question can take as long as the answer holds.
        if (!m_has_keyring)
            m_unavailable_until = MonotonicTime::now() + unavailable_answer_lifetime;
        return m_has_keyring;
    }

    virtual bool verifies_user_with_pin() const override { return true; }

    virtual bool can_keep_credentials() override { return can_verify_user(); }

    virtual bool can_have_credentials() override
    {
        // NB: A keyring that does not say which items it has can have passkeys.
        SecretService service;
        if (!service.find_collection())
            return true;
        auto items = service.search_items(schema_name, {});
        return !items.has_value() || !items->is_empty();
    }

    virtual u64 open_storage(StorageOpener opener, Function<void()> on_done) override
    {
        auto request_id = ++m_storage_request_id;
        // NB: A keyring that is open, as that of a session with a login is, needs no thread. The connection that asks
        //     is gone before the answer, because the caller goes on with its own calls to the keyring from there.
        bool is_open = false;
        {
            SecretService service;
            is_open = service.open();
        }
        if (is_open) {
            on_done();
            return request_id;
        }
        // NB: The user who asks gets the prompt of the keyring also right after one that they did not answer.
        if (opener == StorageOpener::Page && m_keyring_unlock->locked_until.has_value() && MonotonicTime::now() < *m_keyring_unlock->locked_until) {
            on_done();
            return request_id;
        }
        auto time_limit = Core::Timer::create_single_shot(m_storage_time_limit, [keyring_unlock = m_keyring_unlock, request_id] {
            stop_waiting(*keyring_unlock, request_id);
        });
        time_limit->start();
        m_keyring_unlock->waiting.append({ request_id, move(on_done), move(time_limit) });
        if (m_keyring_unlock->is_asking_user)
            return request_id;
        // NB: The user answers the prompt of the keyring in their own time, and the event loop does not wait for it.
        //     The thread has a connection of its own and gives its answer to the event loop that asked.
        m_keyring_unlock->is_asking_user = true;
        Application::the().did_open_system_prompt();
        auto thread = Threading::Thread::construct("Keyring unlock"sv, [keyring_unlock = m_keyring_unlock, event_loop = Core::EventLoop::current_weak()] -> intptr_t {
            bool is_open = false;
            {
                SecretService service;
                is_open = service.open(SecretService::MayAskUser::Yes);
            }
            event_loop->deferred_invoke([keyring_unlock, is_open] {
                keyring_unlock->is_asking_user = false;
                Application::the().did_close_system_prompt();
                if (!is_open)
                    keyring_unlock->locked_until = MonotonicTime::now() + locked_answer_lifetime;
                auto waiting = move(keyring_unlock->waiting);
                for (auto& request : waiting)
                    request.on_done();
            });
            return 0;
        });
        thread->start();
        thread->detach();
        return request_id;
    }

    virtual void cancel_open_storage(u64 request_id) override { stop_waiting(*m_keyring_unlock, request_id); }

    virtual void set_storage_time_limit_for_testing(AK::Duration time_limit) override { m_storage_time_limit = time_limit; }

    virtual u64 verify_user(String const&, RequestPin request_pin, Function<void(bool)> on_complete) override
    {
        auto user_verification_id = ++m_user_verification_id;
        auto verification = make_ref_counted<UserVerification>();
        verification->id = user_verification_id;
        verification->request_pin = move(request_pin);
        verification->on_complete = move(on_complete);
        m_user_verifications.set(user_verification_id, verification);

        Optional<Vault> vault;
        SecretService service;
        if (verification->request_pin && service.open())
            vault = vault_of(service);
        if (!vault.has_value()) {
            Core::EventLoop::current().deferred_invoke([this, user_verification_id] {
                finish_user_verification(user_verification_id, {});
            });
            return user_verification_id;
        }
        verification->vault_record = move(vault->record);
        // NB: The answer comes later, also when the user interface answers the question at once.
        auto reason = verification->vault_record.has_value() ? PinPromptReason::BrowserPinRequired : PinPromptReason::NewBrowserPin;
        Core::EventLoop::current().deferred_invoke([this, verification, reason] {
            if (m_user_verifications.contains(verification->id))
                request_pin_for(verification, reason);
        });
        return user_verification_id;
    }

    virtual void cancel_user_verification(u64 user_verification_id) override
    {
        // NB: The user verification is over at once, so that a PIN that the user gives after this opens nothing.
        auto verification = m_user_verifications.take(user_verification_id);
        if (!verification.has_value())
            return;
        // NB: The answer comes later, as from a platform that takes its prompt away.
        Core::EventLoop::current().deferred_invoke([verification = verification.release_value()] {
            verification->on_complete(false);
        });
    }

    virtual Optional<Vector<PublicKeyCredentialSource>> load_credentials() override
    {
        SecretService service;
        if (!service.open())
            return {};
        auto items = service.search_items(schema_name, {});
        if (!items.has_value())
            return {};
        auto secrets = service.secrets_of(*items);
        // NB: The keyring leaves out the secret of an item that it does not give. A list without that passkey is not
        //     the list of the passkeys, so the read failed, and is done again the next time.
        if (!secrets.has_value() || secrets->size() != items->size())
            return {};
        Vector<PublicKeyCredentialSource> credentials;
        for (auto const& secret : *secrets) {
            auto credential_id = credential_id_of_item(service, secret.item);
            // NB: An item whose attributes the keyring did not give can be a passkey, so the read failed then too.
            if (credential_id.is_error())
                return {};
            if (!credential_id.value().has_value())
                continue;
            // NB: The private key of the credential stays as the keyring has it, which is encrypted.
            if (auto credential = deserialize_credential(credential_id.release_value().release_value(), secret.value); credential.has_value())
                credentials.append(credential.release_value());
        }
        return credentials;
    }

    virtual bool store_credential(PublicKeyCredentialSource const& credential) override
    {
        // NB: The keyring never gets a private key that is not encrypted.
        if (FFI::webview_authenticator_is_credential_private_key({ credential.private_key.data(), credential.private_key.size() }))
            return false;
        auto encoded_credential_id = MUST(encode_base64url(credential.id, AK::OmitPadding::Yes));
        auto data = serialize_credential(credential);
        SecretService service;
        if (!service.open())
            return false;
        // NB: An item of the same attributes takes the place of the one that the keyring has.
        return service.create_item(schema_name, encoded_credential_id.bytes_as_string_view(), label_of(credential), data, credential_content_type);
    }

    virtual void update_credential(PublicKeyCredentialSource const& credential) override
    {
        if (!write_credential_again(credential))
            warnln("Passkeys: Could not update a passkey in the keyring");
    }

    virtual bool remove_credential(ReadonlyBytes credential_id) override
    {
        auto encoded_credential_id = MUST(encode_base64url(credential_id, AK::OmitPadding::Yes));
        SecretService service;
        if (!service.open())
            return false;
        auto items = service.search_items(schema_name, encoded_credential_id.bytes_as_string_view());
        if (!items.has_value())
            return false;
        for (auto const& item : *items) {
            ByteString error_name;
            auto reply = service.call(Message::method_call(secrets_bus_name, item.characters(), secrets_item_interface, "Delete"), error_name);
            // NB: An item that went away after the search is removed, as the caller wants it.
            if (!reply && SecretService::is_no_such_object_error(error_name))
                continue;
            DBusMessageIter results;
            if (!reply || !dbus_message_iter_init(reply.ptr(), &results))
                return false;
            // NB: A keyring that asks the user about each item that it removes would hold the event loop for as long
            //     as the user takes, so the item then stays.
            auto prompt = object_path_at(results);
            if (!prompt.has_value())
                return false;
            if (!is_no_object(*prompt)) {
                warnln("Passkeys: The keyring asks the user before it removes an item, which the browser does not wait for");
                return false;
            }
        }
        return true;
    }

    virtual Optional<bool> has_credential(ReadonlyBytes credential_id) override
    {
        // NB: A keyring that does not answer, or that is locked, can still have the passkey. Only a search that finds no
        //     item says it is gone.
        auto encoded_credential_id = MUST(encode_base64url(credential_id, AK::OmitPadding::Yes));
        SecretService service;
        if (!service.open())
            return {};
        auto items = service.search_items(schema_name, encoded_credential_id.bytes_as_string_view());
        if (!items.has_value())
            return {};
        return !items->is_empty();
    }

    virtual bool unprotect_private_key(PublicKeyCredentialSource& credential) override
    {
        if (m_vault_key.is_empty())
            return false;
        ByteBuffer private_key;
        if (!FFI::webview_passkey_vault_unseal(ffi_bytes(m_vault_key), ffi_bytes(credential.id), ffi_bytes(credential.private_key), &private_key, take_bytes))
            return false;
        credential.private_key = move(private_key);
        return true;
    }

    virtual void protect_private_key(PublicKeyCredentialSource& credential) override
    {
        if (m_vault_key.is_empty() || !FFI::webview_authenticator_is_credential_private_key({ credential.private_key.data(), credential.private_key.size() }))
            return;
        ByteBuffer sealed_private_key;
        if (!FFI::webview_passkey_vault_seal(ffi_bytes(m_vault_key), ffi_bytes(credential.id), ffi_bytes(credential.private_key), &sealed_private_key, take_bytes))
            return;
        secure_zero(credential.private_key.data(), credential.private_key.size());
        credential.private_key = move(sealed_private_key);
    }

private:
    // One user verification, from the question for the PIN to its answer.
    struct UserVerification : public RefCounted<UserVerification> {
        u64 id { 0 };
        RequestPin request_pin;
        Function<void(bool)> on_complete;
        // See Vault::record.
        Optional<ByteBuffer> vault_record;
    };

    static FFI::FfiBytes ffi_bytes(ReadonlyBytes bytes)
    {
        return { bytes.data(), bytes.size() };
    }

    // NB: The bytes can be the key of the vault. A ByteBuffer keeps a key of that size in itself, so a move of the
    //     buffer is a copy that leaves the key behind in the buffer that it came from. The bytes thus go to the
    //     buffer that keeps them, with no buffer in between.
    static void take_bytes(void* context, FFI::FfiBytes bytes)
    {
        auto& buffer = *static_cast<ByteBuffer*>(context);
        buffer.resize(bytes.length);
        ReadonlyBytes { bytes.data, bytes.length }.copy_to(buffer.bytes());
    }

    struct Vault {
        // The record of the vault that the PIN must open, or nothing when the user chooses a new PIN.
        Optional<ByteBuffer> record;
    };

    // The vault that the keyring has now, or nothing when the keyring does not say.
    static Optional<Vault> vault_of(SecretService& service)
    {
        auto passkeys = service.search_items(schema_name, {});
        auto pin_records = service.search_items(pin_schema_name, {});
        if (!passkeys.has_value() || !pin_records.has_value())
            return {};
        // NB: The PIN of a vault whose passkeys are all gone protects nothing, so the user chooses a new one then.
        //     That is also the way on for a user who forgot the PIN: they remove the passkeys that it kept.
        if (passkeys->is_empty())
            return Vault {};
        // NB: The passkeys of a vault whose record is gone cannot be opened again. A new vault beside them would make
        //     new passkeys that a later PIN opens while those do not, so the user removes them first.
        if (pin_records->is_empty()) {
            warnln("Passkeys: The keyring has passkeys but not the record of their PIN. Remove those passkeys in the settings to choose a new PIN.");
            return {};
        }
        // NB: A record that the keyring has but does not give is not a record that is gone. A new vault in its place
        //     would cost the user every passkey of the vault.
        auto secrets = service.secrets_of(*pin_records);
        if (!secrets.has_value() || secrets->is_empty())
            return {};
        return Vault { move(secrets->first().value) };
    }

    void request_pin_for(NonnullRefPtr<UserVerification> verification, PinPromptReason reason)
    {
        verification->request_pin(reason, [this, verification](Optional<String> pin) {
            // NB: The user verification can be over, such as when the page took its request back.
            if (!m_user_verifications.contains(verification->id))
                return;
            if (!pin.has_value()) {
                finish_user_verification(verification->id, {});
                return;
            }
            did_get_pin(verification, pin.release_value());
        });
    }

    void did_get_pin(NonnullRefPtr<UserVerification> verification, String const& given_pin)
    {
        // NB: The user answers in their own time, and the keyring can have another vault by then, such as one that
        //     the user chose a PIN for in another tab. The PIN was then for a vault that is gone: it must not open
        //     that vault, and it must not make a new vault in the place of the one that is there. The user is asked
        //     again, for the vault that the keyring has.
        SecretService service;
        auto vault = service.open() ? vault_of(service) : Optional<Vault> {};
        if (!vault.has_value()) {
            finish_user_verification(verification->id, {});
            return;
        }
        if (vault->record != verification->vault_record) {
            verification->vault_record = move(vault->record);
            request_pin_for(verification, verification->vault_record.has_value() ? PinPromptReason::BrowserPinRequired : PinPromptReason::NewBrowserPin);
            return;
        }

        // NB: One PIN can have more than one sequence of code points. The vault gets one of them.
        auto pin = Unicode::normalize(given_pin.bytes_as_string_view(), Unicode::NormalizationForm::NFC);

        // NB: The key is copied, not moved, for what take_bytes() says. This copy of it is cleared with the answer.
        ByteBuffer vault_key;
        ScopeGuard clear_vault_key = [&] { secure_zero(vault_key.data(), vault_key.size()); };
        if (verification->vault_record.has_value()) {
            switch (FFI::webview_passkey_vault_open(ffi_bytes(*verification->vault_record), ffi_bytes(pin.bytes()), &vault_key, take_bytes)) {
            case FFI::FfiVaultOpenResult::Opened:
                break;
            case FFI::FfiVaultOpenResult::WrongPin:
                request_pin_for(verification, PinPromptReason::BrowserPinWrong);
                return;
            case FFI::FfiVaultOpenResult::Malformed:
                warnln("Passkeys: The keyring has a record of the PIN that the browser cannot read");
                finish_user_verification(verification->id, {});
                return;
            }
        } else {
            // NB: The prompt takes no shorter PIN, so this is not what the user typed there.
            if (pin.code_points().length() < shortest_browser_pin) {
                request_pin_for(verification, PinPromptReason::NewBrowserPin);
                return;
            }
            struct NewVault {
                ByteBuffer record;
                ByteBuffer& key;
            } new_vault { {}, vault_key };
            bool did_create = FFI::webview_passkey_vault_create(
                ffi_bytes(pin.bytes()), &new_vault,
                [](void* context, FFI::FfiBytes record) { take_bytes(&static_cast<NewVault*>(context)->record, record); },
                [](void* context, FFI::FfiBytes key) { take_bytes(&static_cast<NewVault*>(context)->key, key); });
            if (!did_create || !service.create_item(pin_schema_name, {}, "Ladybird passkey PIN"sv, new_vault.record, pin_record_content_type)) {
                finish_user_verification(verification->id, {});
                return;
            }
        }
        finish_user_verification(verification->id, vault_key);
    }

    // Ends the user verification. The user is verified when there is the key of the vault, and the private keys can
    // then be used until the caller has its answer. The key stays with the caller, who clears its own copy.
    void finish_user_verification(u64 user_verification_id, ReadonlyBytes vault_key)
    {
        auto verification = m_user_verifications.take(user_verification_id);
        if (!verification.has_value())
            return;
        bool is_verified = !vault_key.is_empty();
        m_vault_key.resize(vault_key.size());
        vault_key.copy_to(m_vault_key.bytes());
        (*verification)->on_complete(is_verified);
        secure_zero(m_vault_key.data(), m_vault_key.size());
        m_vault_key.clear();
    }

    static ByteString label_of(PublicKeyCredentialSource const& credential)
    {
        if (credential.user_name.has_value() && !credential.user_name->is_empty())
            return ByteString::formatted("Ladybird passkey for {} ({})", credential.rp_id, credential.user_name->to_utf8());
        return ByteString::formatted("Ladybird passkey for {}", credential.rp_id);
    }

    // Writes what changed in a passkey to the item that the keyring has of it.
    // NB: A passkey that is gone from the keyring, such as one that the user removed there, does not come back with what
    //     changed in it. The write goes to the item, not to a new one, so that also a passkey that goes away after the
    //     search stays away.
    bool write_credential_again(PublicKeyCredentialSource const& credential)
    {
        // NB: The keyring never gets a private key that is not encrypted.
        if (FFI::webview_authenticator_is_credential_private_key({ credential.private_key.data(), credential.private_key.size() }))
            return false;
        auto encoded_credential_id = MUST(encode_base64url(credential.id, AK::OmitPadding::Yes));
        SecretService service;
        if (!service.open())
            return false;
        auto items = service.search_items(schema_name, encoded_credential_id.bytes_as_string_view());
        if (!items.has_value())
            return false;
        auto data = serialize_credential(credential);
        for (auto const& item : *items) {
            if (service.write_item(item, data, credential_content_type) == SecretService::ItemWrite::Failed)
                return false;
        }
        return true;
    }

    // The credential id that the item has among its attributes, or nothing when it has none that the browser can
    // read. It is an error when the keyring did not give the attributes, which says nothing about the item.
    static ErrorOr<Optional<ByteBuffer>> credential_id_of_item(SecretService& service, ByteString const& item)
    {
        auto message = Message::method_call(secrets_bus_name, item.characters(), DBUS_INTERFACE_PROPERTIES, "Get");
        DBusMessageIter arguments;
        dbus_message_iter_init_append(message.ptr(), &arguments);
        append_string(arguments, secrets_item_interface);
        append_string(arguments, "Attributes");
        auto reply = service.call(message);
        if (!reply)
            return Error::from_string_literal("The keyring did not give the attributes of an item");
        if (!dbus_message_has_signature(reply.ptr(), "v"))
            return OptionalNone {};
        DBusMessageIter results;
        dbus_message_iter_init(reply.ptr(), &results);
        DBusMessageIter variant;
        dbus_message_iter_recurse(&results, &variant);
        if (dbus_message_iter_get_arg_type(&variant) != DBUS_TYPE_ARRAY || dbus_message_iter_get_element_type(&variant) != DBUS_TYPE_DICT_ENTRY)
            return OptionalNone {};
        DBusMessageIter attributes;
        dbus_message_iter_recurse(&variant, &attributes);
        for (; dbus_message_iter_get_arg_type(&attributes) == DBUS_TYPE_DICT_ENTRY; dbus_message_iter_next(&attributes)) {
            DBusMessageIter entry;
            dbus_message_iter_recurse(&attributes, &entry);
            if (dbus_message_iter_get_arg_type(&entry) != DBUS_TYPE_STRING)
                return OptionalNone {};
            char const* key = nullptr;
            dbus_message_iter_get_basic(&entry, &key);
            if (!dbus_message_iter_next(&entry) || dbus_message_iter_get_arg_type(&entry) != DBUS_TYPE_STRING)
                return OptionalNone {};
            if (StringView { key, strlen(key) } != credential_id_attribute)
                continue;
            char const* value = nullptr;
            dbus_message_iter_get_basic(&entry, &value);
            auto credential_id = decode_base64url(StringView { value, strlen(value) });
            if (credential_id.is_error())
                return OptionalNone {};
            return Optional<ByteBuffer> { credential_id.release_value() };
        }
        return OptionalNone {};
    }

    struct StorageRequest {
        u64 id { 0 };
        Function<void()> on_done;
        NonnullRefPtr<Core::Timer> time_limit;
    };
    // What the event loop knows of the thread that unlocks the keyring. The thread only keeps it alive, so that its
    // answer has a place to go when the backend is gone.
    struct KeyringUnlock : public AtomicRefCounted<KeyringUnlock> {
        Vector<StorageRequest> waiting;
        bool is_asking_user { false };
        Optional<MonotonicTime> locked_until;
    };

    static void stop_waiting(KeyringUnlock& keyring_unlock, u64 request_id)
    {
        auto& waiting = keyring_unlock.waiting;
        auto index = waiting.find_first_index_if([&](auto const& request) { return request.id == request_id; });
        if (!index.has_value())
            return;
        // NB: The prompt of the keyring stays with the user, because the service cannot take it back, see
        //     SecretService::complete_prompt(). The thread goes on for it, so that the next request waits for
        //     that prompt, and a page that asks and takes back again and again gets no prompt for each time.
        Core::EventLoop::current().deferred_invoke([request = waiting.take(*index)] mutable {
            request.on_done();
        });
    }

    AK::Duration m_storage_time_limit { keyring_prompt_timeout };
    u64 m_storage_request_id { 0 };
    NonnullRefPtr<KeyringUnlock> m_keyring_unlock { make_ref_counted<KeyringUnlock>() };

    // The user verifications that wait for the user.
    HashMap<u64, NonnullRefPtr<UserVerification>> m_user_verifications;
    u64 m_user_verification_id { 0 };
    // The key of the vault, for as long as the caller of a user verification takes its answer.
    ByteBuffer m_vault_key;

    bool m_has_keyring { false };
    Optional<MonotonicTime> m_unavailable_until;
};

OwnPtr<PlatformAuthenticatorBackend> PlatformAuthenticatorBackend::create()
{
    return make<PlatformAuthenticatorBackendLinux>();
}

}
