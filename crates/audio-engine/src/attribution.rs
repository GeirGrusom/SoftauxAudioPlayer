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
    /// The render thread was waiting for audio, and the stretcher named here
    /// makes it more slowly than it plays.
    Stretcher { plugin: String },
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
    /// Whether the render thread was short of decoded audio so lately that
    /// the buffer that emptied has not had time to fill again. The evidence
    /// is gathered a moment after the underrun, and by then a slow decoder
    /// may have delivered a block, or its track may have ended and the next
    /// one be decoding well.
    pub starved_lately: bool,
    /// The decoder of the playing track, if it has been reported as slower
    /// than real time.
    pub slow_decoder: Option<&'a str>,
    /// The stretcher, if it makes audio more slowly than it plays or did so
    /// lately.
    pub slow_stretcher: Option<&'a str>,
    /// A slot that was taken out of the chain for being too slow so lately
    /// that the buffer it emptied has not had time to fill again, with the
    /// share of real time it took.
    pub lately_too_slow: Option<(u64, f32)>,
}

/// The share of real time from which a chain is taken to be the cause of an
/// underrun that happens while there is decoded audio for it to work on. A
/// chain this heavy leaves the render thread no room: its load is measured
/// smoothed and from inside the plugin calls, so a chain a little slower
/// than real time can show as a little under 1 at the moment the buffer
/// runs dry.
pub const HEAVY_CHAIN: f32 = 0.8;

/// Works out what an underrun is put down to.
pub fn attribute(evidence: &UnderrunEvidence<'_>) -> UnderrunCause {
    // A chain that takes longer than real time is cause enough, whatever
    // else is going on.
    if evidence.chain.total >= 1.0
        && let Some((slot, load)) = evidence.chain.slowest
    {
        return UnderrunCause::Plugin { slot, load };
    }
    // So is a chain that takes nearly all of real time, when audio was
    // there for it to render.
    if !evidence.waiting_for_decoder
        && evidence.chain.total >= HEAVY_CHAIN
        && let Some((slot, load)) = evidence.chain.slowest
    {
        return UnderrunCause::Plugin { slot, load };
    }
    // And a plugin that has just been switched off for being too slow
    // still has the buffer it emptied to answer for.
    if !evidence.waiting_for_decoder
        && let Some((slot, load)) = evidence.lately_too_slow
    {
        return UnderrunCause::Plugin { slot, load };
    }
    // The stretcher comes after the decoder, and audio that is late for
    // want of the stretcher is late whatever the decoder does.
    if (evidence.waiting_for_decoder || evidence.starved_lately)
        && let Some(plugin) = evidence.slow_stretcher
    {
        return UnderrunCause::Stretcher {
            plugin: plugin.to_owned(),
        };
    }
    if (evidence.waiting_for_decoder || evidence.starved_lately)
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
            starved_lately: false,
            slow_decoder: None,
            slow_stretcher: None,
            lately_too_slow: None,
        }
    }

    // nornheim: SOFT-15/AC14
    #[test]
    fn underrun_just_after_the_render_thread_was_short_of_audio_from_a_slow_decoder_is_put_down_to_the_decoder()
     {
        let cause = attribute(&UnderrunEvidence {
            starved_lately: true,
            slow_decoder: Some("org.example.flac"),
            ..evidence(0.1, Some((7, 0.1)))
        });

        assert_eq!(
            cause,
            UnderrunCause::Decoder {
                decoder: "org.example.flac".into()
            }
        );
    }

    // nornheim: SOFT-15/AC14
    #[test]
    fn underrun_just_after_a_slot_was_switched_off_for_slowness_is_put_down_to_that_slot() {
        let cause = attribute(&UnderrunEvidence {
            lately_too_slow: Some((7, 1.3)),
            ..evidence(0.0, None)
        });

        assert_eq!(cause, UnderrunCause::Plugin { slot: 7, load: 1.3 });
    }

    // nornheim: SOFT-15/AC14
    #[test]
    fn chain_slower_than_real_time_puts_the_underrun_down_to_its_slowest_slot() {
        let cause = attribute(&evidence(1.4, Some((7, 1.2))));

        assert_eq!(cause, UnderrunCause::Plugin { slot: 7, load: 1.2 });
    }

    // nornheim: SOFT-15/AC14
    #[test]
    fn chain_taking_nearly_all_of_real_time_with_audio_to_render_puts_the_underrun_down_to_its_slowest_slot()
     {
        let cause = attribute(&evidence(0.93, Some((7, 0.9))));

        assert_eq!(cause, UnderrunCause::Plugin { slot: 7, load: 0.9 });
    }

    // nornheim: SOFT-15/AC14
    #[test]
    fn chain_taking_nearly_all_of_real_time_while_waiting_for_a_slow_decoder_puts_the_underrun_down_to_the_decoder()
     {
        let cause = attribute(&UnderrunEvidence {
            waiting_for_decoder: true,
            slow_decoder: Some("org.example.flac"),
            ..evidence(0.93, Some((7, 0.9)))
        });

        assert_eq!(
            cause,
            UnderrunCause::Decoder {
                decoder: "org.example.flac".into()
            }
        );
    }

    // nornheim: SOFT-15/AC14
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

    // nornheim: SOFT-15/AC14
    #[test]
    fn slow_chain_is_blamed_before_a_slow_decoder() {
        let cause = attribute(&UnderrunEvidence {
            waiting_for_decoder: true,
            slow_decoder: Some("org.example.flac"),
            ..evidence(1.5, Some((7, 1.5)))
        });

        assert_eq!(cause, UnderrunCause::Plugin { slot: 7, load: 1.5 });
    }

    // nornheim: SOFT-15/AC14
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

    // nornheim: SOFT-15/AC14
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

    // nornheim: SOFT-15/AC14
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

    // nornheim: SOFT-65/AC5
    #[test]
    fn slow_stretcher_while_the_render_thread_waits_puts_the_underrun_down_to_the_stretcher() {
        let cause = attribute(&UnderrunEvidence {
            waiting_for_decoder: true,
            slow_stretcher: Some("org.example.stretch"),
            ..evidence(0.2, Some((7, 0.2)))
        });

        assert_eq!(
            cause,
            UnderrunCause::Stretcher {
                plugin: "org.example.stretch".into()
            }
        );
    }

    // nornheim: SOFT-65/AC5
    #[test]
    fn slow_stretcher_is_blamed_before_a_slow_decoder() {
        let cause = attribute(&UnderrunEvidence {
            starved_lately: true,
            slow_decoder: Some("org.example.flac"),
            slow_stretcher: Some("org.example.stretch"),
            ..evidence(0.0, None)
        });

        assert_eq!(
            cause,
            UnderrunCause::Stretcher {
                plugin: "org.example.stretch".into()
            }
        );
    }

    // nornheim: SOFT-65/AC5
    #[test]
    fn slow_chain_is_blamed_before_a_slow_stretcher() {
        let cause = attribute(&UnderrunEvidence {
            waiting_for_decoder: true,
            slow_stretcher: Some("org.example.stretch"),
            ..evidence(1.4, Some((7, 1.3)))
        });

        assert_eq!(cause, UnderrunCause::Plugin { slot: 7, load: 1.3 });
    }
}
