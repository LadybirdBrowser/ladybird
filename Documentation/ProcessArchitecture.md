# Ladybird process architecture

Ladybird uses a multi-process architecture to improve stability and security in the face of arbitrary (and possibly hostile) web content. Web content runs in sandboxed processes, and work that handles untrusted data, such as parsing images, is split off into further sandboxed helpers. A helper that crashes takes down as little as possible, and a compromised one reaches as little as possible.

## Process overview

```
                             UI
                              |
                             Hub
                              |
     +----------+-------------+-------+----------------+
     |          |                     |                |
 Compositor  WebContent         RequestServer    ImageDecoder
             (renderer)         (per site)       (per site)
                 |
     +-----------+-----------+------------+--------------+
     |           |           |            |              |
 WebRTCClient  MediaServer  AudioServer  CameraServer  ScreenCaptureServer
                 |
         VideoDecoderServer
```

**RequestServer** and **ImageDecoder** are shared by the renderers of a site, while the processes below the renderers each work for a single renderer. **Hub** launches all of them, because the sandboxes keep the others from spawning anything. It then connects them directly to each other, so that a renderer talks to its **RequestServer** or **ImageDecoder** without going through **Hub**.

| Process | Executable | How many | Launched |
| --- | --- | --- | --- |
| **UI** | `ladybird` | One | By the user |
| **Hub** | `ladybird-hub` | One | By **UI**, as it starts |
| **Compositor** | `ladybird-gpu` | One | At startup, and again if it crashes |
| **WebContent** | `ladybird-render` | One per set of documents that must share a process, see [site isolation](#site-isolation) | When a document needs one, with a spare kept ready for the next tab |
| **RequestServer** | `ladybird-net` | One per browsing session and top-level site, plus one per session with no site | The default session's one with no site at startup, the others on first use |
| **ImageDecoder** | `ladybird-image` | One per browsing session and site, or one for a single process | When a renderer first has an image to decode |
| **MediaServer** | `ladybird-media` | One per renderer | When the renderer first needs one |
| **AudioServer** | `ladybird-audio` | One per renderer | When the renderer first needs one |
| **CameraServer** | `ladybird-camera` | One per renderer | When a page of the renderer first looks for a camera |
| **ScreenCaptureServer** | `ladybird-screen` | One per renderer | When a page of the renderer first asks to capture a display |
| **VideoDecoderServer** | `ladybird-video` | One per MediaServer | When its **MediaServer** asks for one, and briefly after startup |
| **WebRTCClient** | `ladybird-webrtc` | One per **WebContent** process | When the renderer first needs one |

On macOS, the kernel does not end a process when its parent dies, so a small **ProcessReaper** helper ends the others when **Hub** is gone; its executable is `ladybird-reaper`.

The executables share the `ladybird` prefix, so that `pgrep -l ladybird` lists all of them. Each name fits in the 15 characters that Linux keeps of a process name.

### Process: UI

This is the application itself, and the only process that talks to the window system. It draws windows, tabs and menus, shows the frames that the **Compositor** presents, and turns what the user does into input for **Hub**. It shows pages as rendered images and receives some of their text, but it never hosts a page's DOM or runs its JavaScript. It is not sandboxed yet.

**UI** and **Hub** talk over the protocols in `Services/Hub/HubServer.ipc` and `Services/Hub/HubClient.ipc`. **UI** may wait for **Hub** to answer, but **Hub** never waits for **UI**, which is why they cannot deadlock. Neither outlives the other: **Hub** ends once the connection closes, and **UI** ends with it if **Hub** is gone.

With `--headless`, **UI** has nothing to do, and **Hub** takes over its process. Windows cannot put another program in a process, so there **UI** starts **Hub**, waits for it, and ends with its exit status.

### Process: Hub

This process launches and connects all the others, and it is not sandboxed yet. It owns the state that must outlive or be shared between renderers: cookies, web storage, IndexedDB databases, blob URLs, permissions and the fonts of the system. Other processes ask **Hub** for these over IPC. Browsing history, bookmarks and favicons belong to **UI**.

**Hub** also keeps its own record of every tab's navigables and documents, and decides which process hosts each document.

### Process: Compositor

This process turns what renderers record into pixels. Renderers send it display lists, visual context trees and scroll state. It plans the layers from those inputs, then rasterizes and presents them with the renderers' canvases, WebGL contexts and video frames. It does the GPU work of rendering, so renderers need no access to the GPU.

It also runs animated images and scrolling, which keeps them moving while a renderer's main thread is busy. For animated images, it gets a connection of its own to the renderer's **ImageDecoder**.

If the **Compositor** crashes, **Hub** launches a new one and reconnects the renderers to it.

### Process: WebContent

This process hosts the main HTML/CSS engine (**LibWeb**) and runs JavaScript (**LibJS**). It gets input events from **Hub** and records its pages for the **Compositor**. It reaches the network only through **RequestServer**, and local files only through **Hub**.

A process holds one page for each tab it has documents in.

Web workers run in this process too, each on a thread of its own with its own JavaScript VM and heap. A dedicated worker runs in the process of its owner. A shared worker runs in the process of the document that starts it, and that process stays alive without pages for as long as it runs a shared worker, as the worker's other owners can be in other processes. A shared worker that may not share a process with its owner, as the owner is cross-origin isolated, gets a **WebContent** process without a page. Each service worker also runs in a process of its own.

### Process: RequestServer

This process uses networking protocols (like HTTP or HTTPS) to make requests on behalf of renderers, and resolves DNS names itself. It asks **Hub** for the cookies of each request, and hands **Hub** the cookies it receives.

Each top-level site has a **RequestServer** of its own in each browsing session, which only makes and caches requests for that site's partitions. Its sandbox confines its cache to that site's directory, and the process rejects requests that a renderer is not bound to make. A session's **RequestServer** with no site serves **Hub** itself and requests made under no site. A site's **RequestServer** ends once it has been idle for a while.

### Process: ImageDecoder

This process decodes images (PNG, JPEG, BMP, ICO, PBM, etc.) into bitmaps. It is strongly sandboxed, and can do little more than receive encoded image data and return bitmaps to its clients. It decodes into shared memory, which it hands to its clients as it is.

A malicious image that takes over a decoder gains access to every image its clients send it. **Hub** shares a decoder only within a browsing session and a site. A renderer's isolation key keeps it from hosting another site's content for the lifetime of the process.

**Hub** derives the site from the renderer's isolation key, so a renderer holding only a site's `data:` page or PDF viewer can share that site's decoder. Origin-keyed pages and workers share by site too. Local files share a decoder of their own. Sandboxed, opaque-origin, extension and WebUI keys each leave the renderer with a private decoder. A renderer without a key also gets its own decoder.

**Hub** launches a decoder when a process first has an image to decode, and ends it once each process it serves is gone or has let go of it. A process lets go of its decoder once it has gone 30 seconds with nothing to decode and no animation playing. Like a process that loses its decoder to a crash, it asks for a new one when it next has an image to decode.

### Processes: MediaServer, AudioServer and VideoDecoderServer

**MediaServer** plays the media of a renderer and encodes the audio and video it sends to peers. **WebContent** sends each live audio block once in its original format. **MediaServer** converts the samples for playback and runs an Opus encoder on a thread for each sender. **WebContent** handles RTP timing and script transforms, decodes received audio and resamples track audio for WebAudio.

**WebContent** connects **MediaServer** directly to **CameraServer** for camera pictures, to **ScreenCaptureServer** for the frames of captured displays and to the **Compositor** for canvas pictures. The **Compositor** also paces the captures of a canvas. **MediaServer** keeps the latest picture and shares it with the playbacks and encoders of that source. It plays these pictures as raw video. Its decoders for compressed video run in a **VideoDecoderServer**, which **Hub** launches on its request. A page asks what can be decoded with calls that must answer at once, so **Hub** launches a **VideoDecoderServer** shortly after startup only to ask what its hardware decoders can decode, and gives the answer to every **MediaServer**. A **MediaServer** that needs it before then asks **Hub** for it. **AudioServer** talks to the audio devices of the system, for both a renderer's **MediaServer** and its WebAudio output.

### Process: CameraServer

**CameraServer** opens the cameras of the system for a renderer. The renderer owns the stream and connects it to **MediaServer**, which reads the pictures directly from buffers shared with **CameraServer**. The renderer learns what the cameras are called only once **Hub** says its tab holds the camera permission, and **Hub** rules on every stream before a camera is opened for it. On Linux the cameras are those of PipeWire, whose socket the sandbox lets the process reach through **Hub** alone. On Windows they are those of Media Foundation, and the cameras that exist only as DirectShow filters, such as OBS's virtual camera. A headless instance has one synthetic camera instead.

### Process: ScreenCaptureServer

**ScreenCaptureServer** captures monitors and windows for a renderer. **Hub** launches it when a page of the renderer first asks to capture a display, and has the user select each source in one of two ways. Before that, **Hub** checks that the asking document is allowed the `display-capture` feature, is a secure context and is in the tab that the user is looking at, and that no selection is under way anywhere in the browser, as the picker is shown once. The user's choice in the picker is the consent, so **Hub** keeps no permission for it and shows no prompt of its own.

Where a system may only capture what its own picker selected, and only in the process that showed the picker, as on macOS, the process presents that picker. Where the process cannot open what it captures by itself, the browser has the user choose instead: on Windows **UI** shows the browser's own picker over the tab, and on Linux **Hub** has the desktop's ScreenCast portal ask the user. **Hub** then hands the process what the user chose: its kind, its label, bytes that name it in a way that only the platform's backend of the process understands, such as the handle of a window or the node of PipeWire, and a descriptor where the backend needs one, such as the connection to PipeWire that the portal opened. The process hears nothing of the request until then, and takes the chosen source as one that it selected. `WebView::DisplayCaptureManager` decides which way a request selects, and a headless instance selects in the process unless a test has the browser's picker answer.

**Hub** alone learns what was selected and what it is called, such as the title of a window, which only **UI** is told so that it can show the user what the tab shares, and grants the renderer a session by number. The renderer opens streams of the session on its own connection to the process, which **Hub** hands out once for each process, and connects its **MediaServer** to each stream that a page plays or sends. The frames go from the process to **MediaServer** alone, in memory that the two share. **Hub** ends a session when its document goes away, when its page or tab closes, when the user stops it, when the desktop takes its source back, or when the renderer says that a capture it was granted did not start, and the process ends with its renderer. `WebView::DisplayCaptureManager` keeps the sessions. A headless instance has a synthetic monitor and window instead, which tests script over the connection of **Hub**. Only macOS, Windows and Linux have a way to capture the screen in it so far, and elsewhere a page that asks is told that capture is not available.

On macOS, the process presents the system's picker and captures what is selected in it with ScreenCaptureKit. The picker is active only while a selection is pending, so that the system's own controls cannot hand the process a selection that nobody asked for. Nothing takes the picker down once it is up, so a selection that **Hub** cancels is answered only when the user answers the picker: what was selected in it is let go of, and **Hub** starts no other selection before that. Each stream asks the system for frames of sRGB as 8-bit 4:2:0 luma and chroma by the matrix of BT.601 in limited range. The frames fit the stream's maximum size, whole, and follow the source as it is resized. The process splits the chroma of each frame into planes as it copies the frame out of the system's surface into memory that it shares with **MediaServer**, and gives the surface back to the system at once. ScreenCaptureKit answers on the main dispatch queue, which the process drains in its event loop, as the **Compositor** does.

The sandbox of the process on macOS allows it the daemon of ReplayKit, which the picker and the capture go through, and shared surfaces. The picker also sets AppKit up, which reaches the window server and Launch Services, so the process sets AppKit up before it applies its sandbox, as an application that the Dock does not show and that has no windows. It loads ScreenCaptureKit then too, which a headless instance never does.

On Windows, the process captures with Windows.Graphics.Capture, whose capture item of a window or monitor only a process of medium integrity can make. So **Hub** makes the item of what the user chose, once it has checked that the window still exists, is shown and has no parent, or that the system still lists the monitor, and marshals it with COM into the bytes that it hands the process, after the handle of the source. **Hub** keeps the item until it forgets the session, however the session ends, and then cuts the process off from it, so that the process can no longer start a capture of the source, though the system does not stop one that is running. The item decides what the process captures for as long as the process is not compromised, and it does not keep a compromised one from the screen, as the sandboxing section below says. The process unmarshals the item, and refuses a source whose handle no longer names a window or monitor, or whose item it cannot take. Each stream has a capture session and a frame pool of its own on a Direct3D 11 device that the process creates before it enters its sandbox, and captures the cursor as its configuration says. The system delivers the frames on threads of its own, and the stream keeps those that are due at its frame rate. The video processor of the GPU scales the part of a frame that shows the source to the stream's maximum size, whole, and converts it to NV12 by the matrix of BT.601 in limited range. The process reads that back on a thread of the stream once the GPU is done, and splits the chroma into planes as it copies the frame into memory it shares with **MediaServer**. Where the GPU has no video processor that can do this, the process reads back the pixels of the source and scales and converts them itself. A stream follows the source as it is resized. A window that is minimized or hidden mutes its streams until it is shown again, and a window or monitor that is gone ends them, which the process looks for four times a second and whenever a muted stream gets a frame, as the system does not always say so.

On Linux, **Hub** reaches the ScreenCast portal over a private connection to the session bus, which it makes once a page first asks. It asks the portal for one monitor or window of the kinds that the page offered and the desktop can share, with the cursor drawn into the frames where the page wants it and the desktop can do that, starts the portal's session, which shows the desktop's dialog, and opens the PipeWire remote of the session, a connection to PipeWire that reaches the chosen node alone. The portal does not say what the source is called, so its label is empty. **Hub** keeps the portal's session until it forgets the session of the process, however that ends, and ends the session when the desktop closes the portal's session, as when the user stops sharing in the desktop's own controls, or when the portal or the bus goes away. A choice that **Hub** gives up on while the dialog is up closes the dialog and the portal's session. The process loads libpipewire as it starts, along with the modules of PipeWire and the plugins that its streams need, before it enters its sandbox, and starts the thread of PipeWire once the first source is chosen. Each stream is a stream of PipeWire of its own on the node, over the remote of its source, which offers to take frames of RGB at a rate that the desktop keeps to the stream's own, and makes a frame of the newest that the desktop filled, of the part that the desktop's crop region says shows the source. The process scales it to the stream's maximum size, whole, and converts it to 8-bit 4:2:0 by the matrix of BT.601 in limited range on the CPU, as on Windows where the GPU cannot. A stream ends when PipeWire says that it failed or that its remote is gone, and nothing mutes it.

### Process: WebRTCClient

This process runs the WebRTC connections of a **WebContent** process, outside of the renderer. It exits once that renderer's connection to it is gone.

## Site isolation

A renderer may be taken over by a page it hosts, so documents of different sites, cross-site frames included, are kept in different processes. The Memory section of `about:settings` chooses whether tabs of one origin or one site share a process.

With `--debug-process ladybird-render`, each new renderer waits for a debugger. A cross-site navigation or frame can start another renderer, so you may need to attach again.

Documents that can script each other synchronously belong to one agent, and an agent runs in one process. When sandboxing gives a document an opaque origin, its content runs in a separate process from the site's unsandboxed content. Within a browsing context group, sandboxed documents with the same precursor origin can share a process.

Local file content, WebUI documents and extension pages have separate processes because those processes hold privileges that a website must not get. A renderer can read local files if its key is for local files or for a sandboxed document with a file origin as its precursor.

**Hub** determines a document's `IsolationKey` before choosing a renderer. A document with an opaque origin can inherit the owner from its creator's key. The document's agent determines whether the key is cross-origin isolated. A page of an extension that a cross-origin isolated page embeds runs apart from the extension's other pages. **Hub** records the initiator's key in the history entry's document state and the creator's key in each blob URL entry. For a network response, the PDF viewer and the error page take their site from the final URL.

**Hub** uses the same creator's key to determine a `data:` document's key across history traversals and reloads, even after the creator's process has exited. Saved sessions omit the creator's key. After a restart, **Hub** derives a new key from the document's origin and its precursor, if any.

A browsing context group keeps a weak reference to the renderer for each key. If a document's agent already has a renderer, that renderer must be able to host the document. Otherwise **Hub** looks for a renderer with the same key in the group before considering other tabs. An extension's pages share across groups within a browsing session.

The first keyed document or worker in a renderer sets its key for life. An existing renderer without a key cannot take a privileged key. A worker starting in a fresh renderer supplies the owner recorded in its settings, or its origin if none was recorded. A worker running in a document's renderer leaves the key unchanged.

## How processes are spawned

`WebView::Process` spawns every helper. It creates the IPC transport first, gives the helper its end, and passes it only the environment variables that the helper needs. On Linux, the transport is a socket pair, and the helper takes its end by name from the table of inherited handles that `Core::Process::spawn()` writes into its environment. On macOS, it is a pair of Mach ports, which the helper fetches from **Hub** by name. On Windows, it is a pipe, along with a connection to a handle broker in **Hub**, since a pipe cannot carry handles. **UI** starts **Hub** the same way, and its handles reach **Hub** and come back through that broker too.

Once two processes need to talk, **Hub** creates a channel and hands an end to each of them as an `IPC::TransportHandle`. Helpers that serve several clients, such as **RequestServer** and **ImageDecoder**, have a separate control connection that only **Hub** speaks, which it uses to connect new clients.

A renderer that needs a helper it does not have yet asks **Hub** for a connection to it over IPC.

## Sandboxing

Every process in the table above except **UI** and **Hub** runs in a sandbox, unless **Hub** was started with `--disable-sandbox`. Each one's sandbox allows only what that process needs.

What a helper needs is its policy: a `Sandbox::Policy` that names the paths, the network access and the system services of the helper, and says the same on every system. It is in the `SandboxPolicy.h` in the helper's directory under `Services`, and the one of **WebContent** is in `Services/RendererSandboxPolicy.h`.

A policy is enforced at two points, because systems differ in who confines a process. **Hub** reads the policy before it launches the helper and calls `Sandbox::prepare_launch()`, which returns what to launch the helper in on a system that confines a process from outside. The helper reads the same policy early in its startup, in the `apply_sandbox()` of the `Sandbox` files in its directory, which is where a system that has a process confine itself does so. The one of **WebContent** is in `Services/RendererSandbox.h`.

On Linux, sandboxes are built from seccomp and Landlock. On kernels without Landlock, a broker process forked from the helper carries out path-based filesystem calls permitted by the helper's path rules. Helpers with an allowed path on eCryptfs also use the broker and keep Landlock active. The seccomp filter installed in a brokered helper returns `EACCES` for `execve()` and `execveat()`, even when Landlock allows executing the file. **ScreenCaptureServer** connects no socket on Linux: it reaches PipeWire over the remote of each source, which **Hub** hands it, reads the configuration of PipeWire and the directories of the modules that it loaded before its sandbox applied, and maps the frames that the desktop shares.

On macOS, sandboxes use Seatbelt.

On Windows, most of a sandbox is in how **Hub** creates the helper: on a token that the system takes for less than the user, in a job, and with mitigations that the system holds the helper to from its first instruction. How much less the token is follows from the policy:

- In lockdown, the token is refused whatever is opened by name, and the helper has untrusted integrity. **WebContent** and **ImageDecoder** run this way, and so does a **WebRTCClient** that is given no network. Such a helper works with what it is handed. The handle broker in **Hub** opens the files that its policy allows, to be read, and makes its pipes.
- A limited token is allowed what every user of the machine is, and not what belongs to the user, and the helper has low integrity. **Hub** marks the paths of the policy for the token where the token is not allowed them already: with an access entry for an identifier that stands for the helpers of that policy, and, on a directory that the helper writes to, with a label that admits writers of low integrity. Both stay on disk.
- **AudioServer** keeps the identity of the user, because the audio service of the system only serves a client that it can take for the user. Its low integrity keeps it from writing to anything of the user, but its token does not keep it from reading.
- **ScreenCaptureServer** has a limited token that is allowed what the users who are logged on at the machine are as well, because Windows.Graphics.Capture only captures for a process that the system can take for one of them. It calls the capture items of **Hub**, which **Hub** admits it to with `Sandbox::admit_helpers_to_com_objects_of_this_process()` as it starts, before anything in **Hub** uses COM. COM decides that for the whole of **Hub**: what calls an object of **Hub** has to be of low integrity at least, and either a helper of that policy or a process of the user that is no helper. No other helper gets in, and a process has to be handed an object of **Hub** before it can call it, which **Hub** only hands that helper. The item decides what an uncompromised process captures. A process that is attached to the window system at low integrity can read the screen and the titles of windows through other interfaces of the system, though, so on Windows the sandbox keeps a compromised **ScreenCaptureServer** from writing to what is the user's, from starting processes and from the clipboard, but not from seeing the screen, nor from the network.

Such a token is too little for a process to start on, so the first thread of a helper starts on a second token, which is allowed what **Hub** is, and gives it up in `Sandbox::enter()`, before anything from the network has reached the helper. Every helper is closed to every other helper, and **Hub** is closed to all of them. The job ends a helper once **Hub** is gone, lets it start no process, and keeps a helper in lockdown from the clipboard and the windows of other programs, and **ScreenCaptureServer** from the clipboard but not from the windows of other programs, unless **Hub** is itself in a job, which the system does not allow such a job to be inside of.

A helper whose policy names no system service other than fonts, shared surfaces and the JIT is also kept from the window system: every call into the part of the kernel that draws and manages windows is refused, on every thread, from the helper's first instruction. **WebContent**, **ImageDecoder**, **RequestServer** and **WebRTCClient** run this way. **ScreenCaptureServer** does not, as capturing and its Direct3D device go through that part of the kernel, but like every helper whose policy names no JIT, GPU or decoding it may not generate code. Windows only holds a process to that if the process has never attached to the window system, and a process attaches as soon as `user32.dll` or `gdi32.dll` loads. So nothing that these helpers load at startup may import either library, directly or through another one such as `ole32.dll`, or the helper ends with `0xC0000142` before it runs. A library that needs one of them for a call that such a helper never makes says so with `ladybird_delay_load()` in its `CMakeLists.txt`, and the library is then loaded when it is first called.

A system call that a Linux sandbox kills the process for is always logged. Most refusals only make the call fail, though, and the process may never say so. To see those too, start Ladybird with `LADYBIRD_SANDBOX_DEBUG=1`. Every helper then logs each system call that its seccomp policy refuses without killing it, and confines its files with the broker even where Landlock exists, so that it can log each path that it refuses. The broker decides by path where Landlock decides by file, and it does not scope signals or abstract sockets, so a refusal that only Landlock causes does not happen in this mode.

On macOS, Seatbelt refuses quietly by default. With `LADYBIRD_SANDBOX_DEBUG=1`, each refusal is logged instead, and `sandboxd` writes a violation report with a backtrace of the helper to the system log, which `log stream --predicate 'process == "sandboxd"'` shows.

## Class overview

```
UI process

    Ladybird::WebContentView           The widget showing a tab
      Ladybird::RemoteView             What the UI knows of the tab's view, and how it reaches it

  - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - -

Hub process

    WebView::ViewImplementation        The view of a tab, such as Hub::View
      WebView::WebContentPage          A page in a WebContent process
        WebView::WebContentClient      The client side of the IPC protocol, one per process

  - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - -

WebContent process

    WebContent::ConnectionFromClient   The server side of the IPC protocol
      WebContent::PageHost             Holds the pages of the process
        WebContent::PageClient         Connects a page to the rest of the process

  - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - - -

LibWeb

    Web::Page
      Web::HTML::Navigable             A tab's top-level traversable, and a navigable for each frame
        Web::DOM::Document             The active document of a navigable, the root of the DOM tree
```

In the **Hub** process, each kind of view derives from `WebView::ViewImplementation`, which shows a tab. A tab's documents may be spread over several processes, so a view reaches each of them through a `WebView::WebContentPage`, and each process through its `WebView::WebContentClient`. `WebView::WebWorkerClient` does the same for a worker on a thread of a **WebContent** process.

`WebView::CanonicalTraversable`, `WebView::CanonicalNavigable` and `WebView::CanonicalDocument` are the record that **Hub** keeps of a tab's navigables and documents, whichever processes host them.

In the **WebContent** process, a `WebContent::ConnectionFromClient` speaks to the `WebView::WebContentClient`. It has a `WebContent::PageHost`, which holds a `WebContent::PageClient` for each page, and each of those owns a `Web::Page`.

Inside **LibWeb**, a `Web::Page` has a top-level traversable, which is a navigable. Each `<iframe>` and similar element has a navigable of its own, and each navigable has an active `Web::DOM::Document`, which is the root node of the DOM tree. A navigable whose document another process hosts is a `Web::HTML::RemoteNavigable` here.

Describing the **LibWeb** object model in detail is outside the scope of this document. See [Browsing Contexts and Navigables](BrowsingContextsAndNavigables.md) for more about navigables.
