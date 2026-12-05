use std::{marker::PhantomData, rc::Rc};
use windows_sys::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED,
};

pub(crate) fn wake() {
    if unsafe { SetThreadExecutionState(ES_DISPLAY_REQUIRED) } == 0 {
        eprintln!("Could not request display wake");
    }
}

// Win32 tracks this request on the thread that owns the capture loop.
pub(crate) struct DisplayAwake(PhantomData<Rc<()>>);

impl DisplayAwake {
    pub(crate) fn acquire() -> Option<Self> {
        if unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED) } == 0 {
            eprintln!("Could not keep the capture display awake");
            return None;
        }
        Some(Self(PhantomData))
    }
}

impl Drop for DisplayAwake {
    fn drop(&mut self) {
        if unsafe { SetThreadExecutionState(ES_CONTINUOUS) } == 0 {
            eprintln!("Could not release the capture display power request");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "uses a real Windows thread execution state"]
    fn display_request_is_present_inside_the_capture_scope_and_released_on_exit() {
        std::thread::spawn(|| {
            let awake = DisplayAwake::acquire().expect("display power request was refused");
            let previous = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED) };
            assert_ne!(previous & ES_DISPLAY_REQUIRED, 0);
            drop(awake);
            let previous = unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            assert_ne!(previous, 0);
            assert_eq!(previous & ES_DISPLAY_REQUIRED, 0);
        })
        .join()
        .unwrap();
    }
}
