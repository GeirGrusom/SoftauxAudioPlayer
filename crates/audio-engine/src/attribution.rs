//! Saying what caused a dropout.
//!
//! When the rendered-audio buffer runs dry, the listener is told why: which
//! plugin was too slow, or which decoder, or that it was neither and the
//! machine or the disk could not keep up. The answer is worked out from what
//! the render and decode threads publish about themselves.

use crate::chain::ChainLoad;

/// What an underrun is put down to.
#[derive(Debug, Clone, PartialEq)]
pub enum UnderrunCause {
    /// The DSP chain took longer than real time. `slot` is the slot that took
    /// the most; `load` is the time it took as a fraction of real time.
    Plugin { slot: u64, load: f32 },
    /// The render thread was waiting for audio, and the decoder named here is
    /// slower than real time.
    Decoder { decoder: String },
    /// Neither a plugin nor a decoder was too slow: the machine was
    /// overloaded, or reading the file stalled. The figures show that the
    /// plugins were within their time.
    System {
        chain_load: f32,
        slowest: Option<(u64, f32)>,
        waiting_for_decoder: bool,
    },
}

/// What was known when the underrun happened.
#[derive(Debug, Clone, PartialEq)]
pub struct UnderrunEvidence<'a> {
    /// How hard the chain was working.
    pub chain: ChainLoad,
    /// Whether the render thread had room for audio and none was decoded.
    pub waiting_for_decoder: bool,
    /// The decoder of the playing track, if it has been reported as slower
    /// than real time.
    pub slow_decoder: Option<&'a str>,
}

/// Works out what an underrun is put down to.
pub fn attribute(evidence: &UnderrunEvidence<'_>) -> UnderrunCause {
    // A chain that takes longer than real time is cause enough, whatever
    // else is going on.
    if evidence.chain.total >= 1.0
        && let Some((slot, load)) = evidence.chain.slowest
    {
        return UnderrunCause::Plugin { slot, load };
    }
    if evidence.waiting_for_decoder
        && let Some(decoder) = evidence.slow_decoder
    {
        return UnderrunCause::Decoder {
            decoder: decoder.to_owned(),
        };
    }
    UnderrunCause::System {
        chain_load: evidence.chain.total,
        slowest: evidence.chain.slowest,
        waiting_for_decoder: evidence.waiting_for_decoder,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(total: f32, slowest: Option<(u64, f32)>) -> UnderrunEvidence<'static> {
        UnderrunEvidence {
            chain: ChainLoad { total, slowest },
            waiting_for_decoder: false,
            slow_decoder: None,
        }
    }

    #[test]
    fn chain_slower_than_real_time_puts_the_underrun_down_to_its_slowest_slot() {
        let cause = attribute(&evidence(1.4, Some((7, 1.2))));

        assert_eq!(cause, UnderrunCause::Plugin { slot: 7, load: 1.2 });
    }

    #[test]
    fn slow_decoder_while_the_render_thread_waits_puts_the_underrun_down_to_the_decoder() {
        let cause = attribute(&UnderrunEvidence {
            waiting_for_decoder: true,
            slow_decoder: Some("org.example.flac"),
            ..evidence(0.2, Some((7, 0.2)))
        });

        assert_eq!(
            cause,
            UnderrunCause::Decoder {
                decoder: "org.example.flac".into()
            }
        );
    }

    #[test]
    fn slow_chain_is_blamed_before_a_slow_decoder() {
        let cause = attribute(&UnderrunEvidence {
            waiting_for_decoder: true,
            slow_decoder: Some("org.example.flac"),
            ..evidence(1.5, Some((7, 1.5)))
        });

        assert_eq!(cause, UnderrunCause::Plugin { slot: 7, load: 1.5 });
    }

    #[test]
    fn waiting_for_a_decoder_that_is_not_slow_puts_the_underrun_down_to_the_system() {
        let cause = attribute(&UnderrunEvidence {
            waiting_for_decoder: true,
            ..evidence(0.2, Some((7, 0.2)))
        });

        assert_eq!(
            cause,
            UnderrunCause::System {
                chain_load: 0.2,
                slowest: Some((7, 0.2)),
                waiting_for_decoder: true,
            }
        );
    }

    #[test]
    fn plugins_within_their_time_and_audio_at_hand_put_the_underrun_down_to_the_system() {
        let cause = attribute(&evidence(0.3, Some((7, 0.25))));

        assert_eq!(
            cause,
            UnderrunCause::System {
                chain_load: 0.3,
                slowest: Some((7, 0.25)),
                waiting_for_decoder: false,
            }
        );
    }

    #[test]
    fn slow_decoder_while_audio_is_at_hand_is_not_blamed() {
        let cause = attribute(&UnderrunEvidence {
            slow_decoder: Some("org.example.flac"),
            ..evidence(0.0, None)
        });

        assert_eq!(
            cause,
            UnderrunCause::System {
                chain_load: 0.0,
                slowest: None,
                waiting_for_decoder: false,
            }
        );
    }
}
