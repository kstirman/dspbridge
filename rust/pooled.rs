// Added to the pinned CamillaDSP mixer in an isolated build directory.
impl Mixer {
    pub fn process_reusing(&mut self, mut input: AudioChunk) -> AudioChunk {
        if self.channels_in != 2
            || self.channels_out != 2
            || input.waveforms.len() != 2
            || input.waveforms.iter().any(|v| v.len() != input.frames)
        {
            return self.process_chunk(&input);
        }
        if self.spare.len() != 2 || self.spare.iter().any(|p| p.len() != input.frames) {
            self.spare = vec![vec![0.0; input.frames]; 2];
        }
        for (out, sources) in self.spare.iter_mut().zip(&self.mapping) {
            out.fill(0.0);
            for source in sources {
                for (dst, sample) in out.iter_mut().zip(&input.waveforms[source.channel]) {
                    *dst += source.gain * *sample;
                }
            }
        }
        std::mem::swap(&mut input.waveforms, &mut self.spare);
        input
    }
}
