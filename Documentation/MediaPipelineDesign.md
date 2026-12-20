# Media Pipeline

## Overview

The media pipeline turns demuxed media data into decoded audio and video, then feeds it to sinks
that are driven by playback time. The pipeline is pull-based: downstream nodes ask upstream nodes
whether data is available, then pull data when the reported status allows it.

The current pipeline is made of three categories of nodes:

- Producers materialize raw audio/video data.
- Sinks consume that raw audio/video data.
- Processors are both producers and sinks, pulling data from an input producer to transform it
  before a downstream sink makes use of it.

Audio and video use separate producer interfaces because the data they carry is different, but their
control flow is intentionally similar.

## Producer Interface

Producers expose three core operations:

- `peek()` reports the current status and, when data is available, exposes the head of the
  producer's output without removing it.
- `consume()` removes the head that a prior `peek()` exposed.
- `set_wake_handler(...)` is used by the downstream node to wake itself when a previously-observed
  status would result in it going to sleep.

Downstream nodes `peek()` when they need new data, then either read the head and `consume()` it or
go to sleep. Peeking without consuming lets a node decide whether to take the head, rather than
being forced to accept data it may have no room for.

## PipelineStatus

`PipelineStatus` is the shared status language between nodes:

- `Pending`: Data is not available yet, but will become available without any new input.
- `HaveData`: A peek exposes data.
- `Blocked`: Data will remain unavailable until new input arrives.
  `Blocked` holds nothing that could become output without that input.
- `Suspended`: The upstream node has released its decoding resources and will not produce data until
  it receives a seek.
- `EndOfStream`: We have reached the end of the input data.
- `Error`: The upstream node encountered an error and cannot continue without a seek.

`HaveData` carries data. All other statuses require handling by downstream code.

`Pending`, `Blocked`, `Suspended`, `EndOfStream` and `Error` are waiting statuses. A downstream node
that normally polls for upstream input seeing these should sleep until its wake handler fires.

`EndOfStream` and `Error` are terminal statuses. They resolve seeks even though they are still
"waiting" statuses for helper APIs, because no more data is required to decide the seek has
completed.

A node that combines inputs reports `Blocked` when any input it requires is `Blocked`, since its
output cannot progress until that input does. A processor reports `Blocked` only when its input is
`Blocked` and none of the data it holds can be output.

## Wake Handlers

Wake handlers do not carry state. A wake means the downstream node should `peek()` again.

Nodes should dispatch a wake when the downstream node may be waiting, and the status has changed.
This includes changes between `Pending` and `Blocked`, so that sinks can report both.

Some nodes (i.e. AudioMixer) may also wake when moving away from a previously dispatched
`EndOfStream`, so stale EOS state can be recovered after a seek or after new input becomes
available.

## Checkpoints

The pipeline can carry a `PipelineCheckpoint`, a monotonic integer indicating what data has been
processed so far by the pipeline. When a node peeks a checkpoint, it passes it on downstream
immediately, rather than waiting for its output to reach the data the checkpoint was introduced at.
A node that takes multiple inputs only passes on their oldest checkpoint, ensuring that the output
only advances to a new checkpoint once all its inputs have produced it.

This is used by the playback manager to determine when its state may still be pending a change due
to appended data. This is exposed to the media element to allow it to stay alive while a source
buffer's append is still propagating through the pipeline.

## Seeking

Seeking is initiated downstream and forwarded upstream. For downstream nodes, a seek completes when
the upstream node reports a status that resolves the new position. Usually that means `HaveData`,
but `EndOfStream` or `Error` can also complete the wait.

Sinks report pipeline status changes to their users. A user such as the playback manager can
interpret a seek-resolving status as seek completion.

If a node forwards a seek upstream, it can clear or invalidate its cached data, since the upstream
node is required to emit data at or before the target timestamp.

However, if a node uses its cached data to resolve seeks, it must also resolve seeks past the last
frame in that cached data if its last known status is `EndOfStream`. This ensures that a seek past
EOS will not invalidate in-flight frames by bumping a seek generation.

## Decoded Data Producers

Decoded data producers run demux and decode video/audio data into queues in order to absorb variance
in processing for each individual coded frame.

When a downstream `consume()` removes an item from the queue, the producer wakes its decoder thread
so it can refill the queue. When the queue is full and no downstream activity occurs for the idle
timeout, the producer auto-suspends: it drops its decoder, its queue, and any frame pool buffers it
can free, then wakes the consumer with a `Suspended` status.

A producer reports `Blocked` while its queue is empty, its demuxer read is blocked, and its decoder
has no decode in progress that could produce output. When the coded data that a blocked read needs
becomes available, the producer stops reporting `Blocked` immediately.

`peek()` and `consume()` defer the idle timeout, but they never resume a suspended producer. When a
downstream node needs new data, it must explicitly `seek()` the suspended node to resume it, so that
the pipeline may insert pre-roll data at any stage where it is needed (i.e. for audio stretching).

## Playback Manager

`PlaybackManager` creates, modifies and drives the end-to-end playback pipeline. When media data is
received, it will spawn a thread to determine what tracks are present, and connect the necessary
nodes for playback to begin.

Behavior is defined through state handlers derived from `PlaybackStateHandler`, with each overriding
methods for various functions and signals to determine when to transition to another state. Upon
entering or exiting, a state handler will drive changes to the pipeline, like pausing/resuming or
seeking.

The media time is derived from the audio sink when audio is used, otherwise `MonotonicMediaClock`
calculates time from the monotonic clock.

## Live Playback

A `PlaybackManager` in `PlaybackMode::Live` plays media as it is captured, such as a MediaStream. Its
aim is to present what is happening now, a short fixed delay behind capture, rather than to present
every piece of media that was captured.

- Each live track has a `LiveDemuxer`, which places media on the timeline by when it was captured. Audio
  and video from different sources line up with each other, and media that arrives too late for the
  current time is dropped.
- The playback never waits for data. Its time follows the monotonic clock at a fixed rate, and
  `LiveAudioSink` plays whatever audio is due when its output plays, with silence where none has
  arrived. Video holds its last frame until the next one is due.
- Resuming after a pause goes on from what is being captured at that moment.
- Media that can't be decoded doesn't stop playback. The track goes on from its next keyframe. A frame
  whose data the decoder reports as corrupted is skipped, the same decoder goes on with the frames after
  it, and the source is asked for a keyframe.
- Playback ends once every source has ended and their media has played out. Paused playback ends as soon as
  every source has ended, as resuming would go on from after all of their media.

### Live Audio

A track with a playback or a WebRTC sender has one `AudioTrackSource` in the renderer. Its sink
copies interleaved floats on the producing thread. The main thread sends each block once, with its
rate, channel count, capture time and position in the track's audio. The position counts samples
even when blocks are dropped. Both the main-thread queue and the blocks awaiting acknowledgement
from the MediaServer have a 100 ms budget. An empty queue accepts one longer block. A 20 ms burst
at 192 kHz can span thirty Web Audio render quanta, so the queues account for time across blocks.

The MediaServer's `LiveAudioSource` accepts the Web Audio range of 3 to 768 kHz and uses up to the
first two channels. It converts once per playback format and shares the samples among the
subscribed demuxers. They use capture time to place the samples on their own timelines. A paused
playback cannot hold up another playback.

Each sender has its own `AudioEncoder` thread. It resamples to 48 kHz, duplicates mono into both
channels and encodes 20 ms stereo Opus frames at 64 kbit/s. When more than 100 ms of audio waits,
it drops the oldest blocks. After a gap or a change of input format the encoder starts a new
frame at the corresponding position on the track's clock.

At most five packets are on their way back to the renderer. It acknowledges each packet and
drops any that took more than 100 ms to arrive. It uses the first sample index at 48 kHz for
RTP timestamps, numbers the packets and runs any script transform. It sends nothing for a
muted, disabled or ended track.

A connection supports 256 audio sources and 64 audio encoders. An unavailable source fails
only the subscriptions that need it. A playback adds a track once it can subscribe. A sender
releases its subscription if its encoder is refused or cannot start. A lost connection notifies
each track's source so it can recreate the source and its encoders.
The renderer still decodes incoming WebRTC audio and converts track audio for WebAudio nodes.

### Camera, Display and Canvas Pictures

Each camera, captured display or canvas with subscribers has a `LivePictureSource` in the
MediaServer. The renderer connects the CameraServer, the ScreenCaptureServer or the Compositor
directly to that picture source. All three use LibMedia's Rust picture feed writer to lend shared
buffers, which hold I420 pictures of cameras and displays and BGRA pictures of canvases. The
MediaServer copies each picture into a pool slot before releasing the buffer. The writer reclaims
outstanding loans when the reader disconnects.

The CameraServer asks Hub for permission and opens the platform's camera. Each stream has three
buffers. Its Rust session drops frames beyond the requested rate or when all three buffers are
busy. It converts and scales the remaining frames on the camera's thread.

The ScreenCaptureServer uses four buffers per stream and lends at most two at a time. It keeps
the latest picture for a reader that attaches later and replaces the buffers when the frame
size changes. The feed identifies these pictures as sRGB converted with the BT.601 matrix in
limited range. Camera pictures have unspecified primaries and transfer characteristics.

After each task that draws on a captured 2D or WebGL canvas, the renderer checks that the canvas is
origin-clean, flushes the drawing commands and tells the Compositor of the new frame on the same
connection. The Compositor keeps to the frame rate: it captures a frame that is due at once, and an
early one a little later unless another takes its place. It never captures a canvas that was drawn
to since it was told, as that drawing may be incomplete or have tainted the canvas.

The Compositor reads the pixels into one of three shared buffers. It lends at most two buffers at
once and keeps the latest picture for a slow or late reader. Resizing replaces the buffers. The
MediaServer converts the premultiplied sRGB pixels directly into I420 in a pool slot.

A placeholder canvas shows frames that its OffscreenCanvas commits, possibly from a worker in
another process. The renderer names the placeholder and the frame rate once, and the Compositor
then captures each committed frame that is due at that rate, whatever the main thread of the page
does meanwhile. It checks that the frame is origin-clean itself, and tells the renderer when that
or the size changes.

The bitmap of a bitmap renderer canvas stays in the renderer. The renderer registers it with the
Compositor as it would for painting and asks for a picture of it, so its pictures take the same way
as those of other canvases. A blank bitmap goes as a transparent one, and so cannot overtake a
picture before it.

The MediaServer makes black pictures itself. The renderer only gives their size, for a canvas without
a context and for a WebRTC sender whose track is muted, disabled or ended.

When the last subscriber leaves, the channel closes. The camera stays open for its live tracks,
but the CameraServer skips conversion until another reader attaches. The renderer makes a new
channel when a subscriber returns or the MediaServer is replaced. Without subscribers the renderer
still has the Compositor capture the initial picture and each explicit `requestFrame()`. Automatic
captures wait in the Compositor until a subscriber returns.

A new subscriber gets the latest picture if one is available. The source repeats that picture
each second while idle, so playback can show a late last frame and a peer can tell the stream is
still live.

Each playback's `LiveDemuxer` passes the slot through the raw YUV decoder. A playback can hold up
to sixteen pictures, including those already handed to the producer. Each encoder takes the latest
picture when ready and skips any it missed. If the pool of 32 slots fills, two more slots serve
only encoders so paused previews cannot stop a sender.

## Audio Pipeline

The usual audio path is:

```text
DecodedAudioProducer
    -> AudioMixer
    -> AudioTimeStretchProcessor
    -> AudioPlaybackSink
    -> PlaybackStream
```

`AudioPlaybackSink` owns a small queue of `AudioBlock`s pulled from upstream, which it fills on a
separate thread to avoid blocking the `PlaybackStream` data callback. It starts pulling input when
its `start()` method is called, so that all inputs can be connected first. When its input reaches
`EndOfStream`, it continues producing silence to allow the time to advance in case there is video
data still available.

`AudioMixer` sequences/mixes audio from multiple inputs into a single output. It emits silence for
gaps, and pauses output when any input indicates data is not ready yet. When all inputs are at
`EndOfStream`, the output becomes `EndOfStream` as well.

`AudioTimeStretchProcessor` stretches audio without affecting pitch.

## Video Pipeline

The usual video path is:

```text
DecodedVideoProducer -> DisplayingVideoSink
```

`DisplayingVideoSink` keeps the current frame and the next frame. It advances when playback time
passes the current frame's display interval.

Video seeks are comparatively expensive, so the sink can satisfy some seeks locally when the
requested timestamp is already covered by the current or next frame interval. This avoids
unnecessary upstream seeks during scrubbing. The same optimization is less important for audio
because it decodes exponentially faster.

## Threading

The media pipeline crosses several threads:

- The main thread coordinates playback state and serializes cross-thread communication through its
  event loop
- Decoded data producers manage decoding threads to amortize the cost to decode each frame
- The audio sink runs a processing thread to amortize the cost of mixing/stretching each audio block
- The playback stream data callback is invoked from an (often system-managed) thread

Data should only be consumed via `peek()` and `consume()` from a single thread, to allow producers
to use lock-free structures internally. Control methods like `seek()` should similarly only initiate
from a single thread, or be otherwise serialized.

Avoid synchronous callback dispatch while holding locks unless the callee is known not to reenter
the same pipeline. Deferred dispatch is often used to keep lock ordering simple.

Wake handlers must be removed before disconnecting or destroying a node. An upstream node must never
invoke a handler after downstream has cleared it.
