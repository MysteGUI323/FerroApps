//! What `IMFMediaStream2::SetStreamState` should do for each transition.
//! Follows Microsoft's SimpleMediaSource and the working VCamSample: state
//! changes queue no stream events of their own.

use windows::Win32::Media::MediaFoundation::{
    MF_STREAM_STATE, MF_STREAM_STATE_PAUSED, MF_STREAM_STATE_RUNNING, MF_STREAM_STATE_STOPPED,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    /// Already in that state.
    None,
    /// Just record the new state.
    SetOnly,
    /// Re-initialize the sample allocator and reattach to the app; no event.
    Resume,
    /// Uninitialize the allocator and queue MEStreamStopped.
    Stop,
}

pub fn transition(current: MF_STREAM_STATE, requested: MF_STREAM_STATE) -> Transition {
    if current == requested {
        Transition::None
    } else if requested == MF_STREAM_STATE_STOPPED {
        Transition::Stop
    } else if requested == MF_STREAM_STATE_PAUSED {
        Transition::SetOnly
    } else if requested == MF_STREAM_STATE_RUNNING && current == MF_STREAM_STATE_STOPPED {
        Transition::Resume
    } else {
        Transition::SetOnly
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::MediaFoundation::{
        MF_STREAM_STATE_PAUSED as P, MF_STREAM_STATE_RUNNING as R, MF_STREAM_STATE_STOPPED as S,
    };

    #[test]
    fn same_state_is_a_no_op() {
        for st in [S, P, R] {
            assert_eq!(transition(st, st), Transition::None);
        }
    }

    #[test]
    fn pause_is_accepted_from_any_state() {
        assert_eq!(transition(R, P), Transition::SetOnly);
        assert_eq!(transition(S, P), Transition::SetOnly);
    }

    #[test]
    fn running_from_paused_only_sets_state() {
        assert_eq!(transition(P, R), Transition::SetOnly);
    }

    #[test]
    fn running_from_stopped_resumes_without_event() {
        assert_eq!(transition(S, R), Transition::Resume);
    }

    #[test]
    fn stopping_stops() {
        assert_eq!(transition(R, S), Transition::Stop);
        assert_eq!(transition(P, S), Transition::Stop);
    }
}
