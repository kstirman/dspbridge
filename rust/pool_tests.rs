use camillalib::{audiodevice::AudioChunk, config, mixer::Mixer};

#[test]
fn reuse_matches_original_and_preserves_valid_frames() {
    let source = |channel| config::MixerSource {
        channel,
        gain: Some(-3.0),
        inverted: Some(channel == 1),
        mute: None,
        scale: None,
    };
    let mut mixer = Mixer::from_config(
        "stereo".into(),
        config::Mixer {
            description: None,
            channels: config::MixerChannels { r#in: 2, out: 2 },
            mapping: vec![config::MixerMapping {
                dest: 0,
                sources: vec![source(0), source(1)],
                mute: None,
            }],
        },
    );
    let mut prior = None;
    for frames in [128, 128, 128, 17, 17] {
        let waveforms = vec![vec![0.25; frames], vec![-0.5; frames]];
        let ptr = waveforms[0].as_ptr();
        let input = AudioChunk {
            frames,
            channels: 2,
            minval: -0.5,
            maxval: 0.25,
            timestamp: std::time::Instant::now(),
            valid_frames: frames - 1,
            waveforms,
        };
        let original = mixer.process_chunk(&input);
        let pooled = mixer.process_reusing(input);
        assert_eq!(pooled.waveforms, original.waveforms);
        assert_eq!(pooled.valid_frames, original.valid_frames);
        assert_eq!(pooled.timestamp, original.timestamp);
        if let Some((size, address)) = prior {
            if frames == size {
                assert_eq!(pooled.waveforms[0].as_ptr(), address);
            }
        }
        prior = Some((frames, ptr));
    }
}
