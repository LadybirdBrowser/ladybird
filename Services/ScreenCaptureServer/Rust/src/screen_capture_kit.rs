/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The backend of macOS, which captures what the user selects in the system's picker with ScreenCaptureKit.
// Its selections, sources and streams live on the main thread, where the picker and every SCStream are messaged.

mod frameworks;
mod picker;
mod stream;
mod stream_driver;
#[cfg(test)]
mod tests;

use crate::backend::{
    Backend, CaptureStream, OpenStreamError, PendingSelection, SelectedSource, SelectionCompletion, SelectionOptions,
    StreamConfiguration, StreamSink,
};
use frameworks::Frameworks;
use ladybird_objc::{AutoreleasePool, Class, ObjcBool, RawId, ThreadSafeId, sel, send};
use libmedia_rust::gfx::Size;
use picker::{PickerShared, register_picker_observer_class};
use std::sync::Arc;
use stream::{StreamOutputClass, register_stream_output_class};

unsafe extern "C" {
    fn pthread_main_np() -> i32;
}

// NSApplicationActivationPolicyProhibited of <AppKit/NSRunningApplication.h>.
const ACTIVATION_POLICY_PROHIBITED: isize = 2;

/// The picker asks AppKit for the window of the application as it is presented, which sets the application up if
/// nothing has, and setting it up reaches the window server and Launch Services, which the sandbox closes. So the
/// backend sets the application up as it is made, as one that the Dock does not show and that has no windows.
fn set_up_application() -> Result<(), String> {
    let class = Class::named(c"NSApplication").ok_or("The class NSApplication is missing")?;
    let _pool = AutoreleasePool::push();
    // SAFETY: `+sharedApplication` takes nothing and answers the application, and `-setActivationPolicy:` takes a policy
    // and answers whether it was taken.
    unsafe {
        let application: RawId = send(class.as_ptr(), sel!("sharedApplication"), ());
        if application.is_nil() {
            return Err("AppKit set up no application".to_string());
        }
        if send::<_, ObjcBool>(
            application.as_ptr(),
            sel!("setActivationPolicy:"),
            (ACTIVATION_POLICY_PROHIBITED,),
        ) == 0
        {
            ak::warnln!("ScreenCaptureServer: AppKit kept the application's activation policy");
        }
    }
    Ok(())
}

pub struct ScreenCaptureKitBackend {
    picker: Arc<PickerShared>,
}

impl ScreenCaptureKitBackend {
    /// Loads ScreenCaptureKit, where this system has what the backend uses of it. Called on the main thread, before
    /// the sandbox applies.
    pub fn create() -> Result<Self, String> {
        // SAFETY: The call only asks which thread this is.
        if unsafe { pthread_main_np() } == 0 {
            return Err("The backend has to live on the main thread, where the picker is reached".to_string());
        }
        let frameworks = Arc::new(Frameworks::load()?);
        for class in [
            c"SCContentSharingPicker",
            c"SCContentSharingPickerConfiguration",
            c"SCStream",
            c"SCStreamConfiguration",
        ] {
            if Class::named(class).is_none() {
                return Err(format!("The class {} is missing", class.to_string_lossy()));
            }
        }
        set_up_application()?;
        let observer_class =
            register_picker_observer_class().ok_or("Could not define the class of the picker's observer")?;
        let stream_output_class =
            register_stream_output_class().ok_or("Could not define the class of the output of a stream")?;
        Ok(Self {
            picker: PickerShared::new(frameworks, observer_class, stream_output_class),
        })
    }
}

impl Backend for ScreenCaptureKitBackend {
    fn select_source(
        &mut self,
        options: &SelectionOptions,
        completion: SelectionCompletion,
    ) -> Box<dyn PendingSelection> {
        self.picker.select(options, completion)
    }
}

/// What the user selected in the picker.
struct ScreenCaptureKitSource {
    // An SCContentFilter, which is only messaged on the main thread.
    filter: ThreadSafeId,
    // As the source was selected. Each stream follows the size of the source from its frames.
    source_size: Size<u32>,
    frameworks: Arc<Frameworks>,
    stream_output_class: StreamOutputClass,
}

impl SelectedSource for ScreenCaptureKitSource {
    fn open_stream(
        &mut self,
        configuration: &StreamConfiguration,
        sink: Arc<dyn StreamSink>,
    ) -> Result<Box<dyn CaptureStream>, OpenStreamError> {
        stream::open(self, configuration, sink)
    }
}
