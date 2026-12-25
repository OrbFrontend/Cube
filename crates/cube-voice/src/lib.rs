//! Speech for Cube: what you say becomes text (`whisper`), and replies can be
//! spoken. Knows nothing of Cube's engine: cube-cli connects them.

pub mod audio;
pub mod speak;
pub mod spoken;
pub mod whisper;
