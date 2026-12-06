//! A per-configuration catalog of short sounds stored as playable PCM WAV files.

use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use symphonia::core::codecs::audio::{AudioDecoderOptions, well_known::CODEC_ID_MP3};
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::{MediaSourceStream, ReadOnlySource};
use symphonia::default::formats::{MpaReader, WavReader};

const MAX_INPUT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_RATE: u32 = 192_000;
const MAX_SECONDS: u32 = 5;
const WAV_HEADER: usize = 44;
const MAX_DIRECTORY_ENTRIES: usize = 8192;
const LABEL_BYTES: usize = 48;
const FILE_PREFIX: &str = "compi-import-";
const TOO_LONG: &str = "Notification sounds must be five seconds or shorter.";
const TOO_LARGE: &str = "Choose an audio file no larger than 16 MiB.";
const BAD_WAV: &str = "The WAV file has an invalid or incomplete header or data chunk.";

#[derive(Clone, Debug)]
pub(crate) struct ImportedSound {
    pub(crate) id: u64,
    pub(crate) label: String,
    pub(crate) path: PathBuf,
}

pub(crate) fn list(config: &Path) -> Result<Vec<ImportedSound>, String> {
    Catalog::for_config(config)?.list()
}

pub(crate) fn import(config: &Path, input: &Path) -> Result<ImportedSound, String> {
    Catalog::for_config(config)?.import(input)
}

pub(crate) fn remove(sound: &ImportedSound) -> Result<(), String> {
    let name = sound.path.file_name().and_then(|name| name.to_str());
    if name.and_then(parse_name).map(|(_, id, _)| id) != Some(sound.id) {
        return Err("Cannot remove a file that is not an imported sound.".into());
    }
    if !catalog_directory(sound.path.parent().ok_or("Invalid imported sound path.")?)? {
        return Ok(());
    }
    match fs::remove_file(&sound.path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Cannot remove imported sound: {error}")),
    }
}

struct Catalog {
    dir: PathBuf,
    namespace: String,
}

impl Catalog {
    fn for_config(config: &Path) -> Result<Self, String> {
        let config = std::path::absolute(config)
            .map_err(|error| format!("Cannot locate this configuration: {error}"))?;
        #[cfg(target_os = "macos")]
        let dir = std::env::home_dir()
            .ok_or("Cannot locate your Library/Sounds folder.")?
            .join("Library/Sounds");
        #[cfg(not(target_os = "macos"))]
        let dir = config
            .parent()
            .ok_or("Cannot locate this configuration's folder.")?
            .join("notification-sounds");
        Self::new(&config, dir)
    }

    fn new(config: &Path, dir: PathBuf) -> Result<Self, String> {
        if config.file_name().is_none() {
            return Err("Cannot locate this configuration's file.".into());
        }
        let digest = Sha256::digest(config.as_os_str().as_encoded_bytes());
        let namespace = format!(
            "{:032x}",
            u128::from_be_bytes(digest[..16].try_into().unwrap())
        );
        Ok(Self { dir, namespace })
    }

    fn list(&self) -> Result<Vec<ImportedSound>, String> {
        let mut sounds = Vec::new();
        if !catalog_directory(&self.dir)? {
            return Ok(sounds);
        }
        let read_error = |error| format!("Cannot list imported sounds: {error}");
        let entries = fs::read_dir(&self.dir).map_err(read_error)?;
        for (index, entry) in entries.enumerate() {
            if index == MAX_DIRECTORY_ENTRIES {
                return Err("The sounds folder contains too many files to scan.".into());
            }
            let entry = entry.map_err(read_error)?;
            let name = entry.file_name();
            let Some((namespace, id, label)) = name.to_str().and_then(parse_name) else {
                continue;
            };
            if namespace == self.namespace && entry.file_type().map_err(read_error)?.is_file() {
                sounds.push(ImportedSound {
                    id,
                    label: label.to_owned(),
                    path: entry.path(),
                });
            }
        }
        sounds.sort_unstable_by(|a, b| a.label.cmp(&b.label).then_with(|| a.id.cmp(&b.id)));
        Ok(sounds)
    }

    fn import(&self, input: &Path) -> Result<ImportedSound, String> {
        let wave = decode(&read_input(input)?)?;
        let digest = Sha256::digest(&wave);
        let id = u64::from_be_bytes(digest[..8].try_into().unwrap());
        if let Some(existing) = self.list()?.into_iter().find(|sound| sound.id == id) {
            if same_audio(&existing.path, &wave)
                .map_err(|error| format!("Cannot read existing imported sound: {error}"))?
            {
                return Ok(existing);
            }
            return Err(
                "An existing sound has this ID but different audio. Remove it before importing again."
                    .into(),
            );
        }

        let label = label(input);
        let path = self.dir.join(format!(
            "{FILE_PREFIX}{}-{id:016x}-{label}.wav",
            self.namespace
        ));
        let save_error = |error| format!("Cannot save imported sound: {error}");
        fs::create_dir_all(&self.dir).map_err(save_error)?;
        let mut file = tempfile::Builder::new()
            .prefix(".compi-sound-")
            .tempfile_in(&self.dir)
            .map_err(save_error)?;
        file.write_all(&wave).map_err(save_error)?;
        file.as_file().sync_all().map_err(save_error)?;
        file.persist_noclobber(&path)
            .map_err(|error| save_error(error.error))?;
        #[cfg(unix)]
        if let Ok(dir) = File::open(&self.dir) {
            let _ = dir.sync_all();
        }
        Ok(ImportedSound { id, label, path })
    }
}

fn same_audio(path: &Path, wave: &[u8]) -> io::Result<bool> {
    let mut file = File::open(path)?;
    if file.metadata()?.len() != wave.len() as u64 {
        return Ok(false);
    }
    let mut buffer = [0; 8192];
    for expected in wave.chunks(buffer.len()) {
        let actual = &mut buffer[..expected.len()];
        file.read_exact(actual)?;
        if actual != expected {
            return Ok(false);
        }
    }
    Ok(true)
}

fn catalog_directory(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err("The sounds folder is not a regular directory.".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("Cannot open the sounds folder: {error}")),
    }
}

fn parse_name(name: &str) -> Option<(&str, u64, &str)> {
    let name = name.strip_prefix(FILE_PREFIX)?.strip_suffix(".wav")?;
    let (namespace, rest) = name.split_once('-')?;
    let (id, label) = rest.split_once('-')?;
    let hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    if namespace.len() != 32
        || !namespace.bytes().all(hex)
        || id.len() != 16
        || !id.bytes().all(hex)
        || label.is_empty()
        || label.chars().any(char::is_control)
    {
        return None;
    }
    Some((namespace, u64::from_str_radix(id, 16).ok()?, label))
}

fn label(input: &Path) -> String {
    let mut safe = String::new();
    let mut space = false;
    if let Some(stem) = input.file_stem() {
        for ch in stem.to_string_lossy().chars() {
            if ch.is_alphanumeric() || ch == '-' {
                if safe.len() + usize::from(space) + ch.len_utf8() > LABEL_BYTES {
                    break;
                }
                if space {
                    safe.push(' ');
                }
                safe.push(ch);
                space = false;
            } else {
                space = !safe.is_empty();
            }
        }
    }
    if safe.is_empty() {
        "Imported sound".into()
    } else {
        safe
    }
}

fn read_input(path: &Path) -> Result<Vec<u8>, String> {
    let read_error = |error| format!("Cannot read the selected audio file: {error}");
    let metadata = fs::metadata(path).map_err(read_error)?;
    if !metadata.is_file() {
        return Err("Choose a WAV or MP3 file, not a folder or device.".into());
    }
    if metadata.len() > MAX_INPUT_BYTES {
        return Err(TOO_LARGE.into());
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    File::open(path)
        .map_err(read_error)?
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(TOO_LARGE.into());
    }
    Ok(bytes)
}

fn decode(input: &[u8]) -> Result<Vec<u8>, String> {
    let is_wave = input.starts_with(b"RIFF");
    let input = if is_wave {
        validate_wave(input)?
    } else {
        mp3_audio(input)?
    };
    // Keep MPEG seeking disabled: bitrate-based duration estimates can trim valid frames in VBR.
    let stream = MediaSourceStream::new(Box::new(ReadOnlySource::new(input)), Default::default());
    let open_error = |error| format!("Cannot open WAV or MP3 audio: {error}");
    let mut reader: Box<dyn FormatReader> = if is_wave {
        Box::new(WavReader::try_new(stream, FormatOptions::default()).map_err(open_error)?)
    } else {
        Box::new(MpaReader::try_new(stream, FormatOptions::default()).map_err(open_error)?)
    };
    let track = reader
        .tracks()
        .first()
        .ok_or("The file has no audio track.")?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or("The file has no audio track.")?;
    if !is_wave && params.codec != CODEC_ID_MP3 {
        return Err("Choose a WAV or MP3 audio file.".into());
    }
    let rate = params.sample_rate.ok_or("The audio has no sample rate.")?;
    let channels = params.channels.as_ref().map_or(0, |value| value.count());
    validate_spec(rate, channels)?;
    let max_frames = u64::from(rate) * u64::from(MAX_SECONDS);
    let expected_frames = track.num_frames;
    if expected_frames.is_some_and(|frames| frames > max_frames) {
        return Err(TOO_LONG.into());
    }
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|error| format!("Unsupported WAV or MP3 encoding: {error}"))?;
    let frame_bytes = channels * 2;
    let max_bytes = WAV_HEADER + max_frames as usize * frame_bytes;
    let capacity = WAV_HEADER + expected_frames.unwrap_or(0) as usize * frame_bytes;
    let mut wave = Vec::with_capacity(capacity);
    wave.resize(WAV_HEADER, 0);
    let mut raw_frames = 0;
    while let Some(packet) = reader
        .next_packet()
        .map_err(|error| format!("Cannot read audio data: {error}"))?
    {
        raw_frames += packet.block_dur().get();
        // Allow MP3 encoder delay and padding, but don't decode an arbitrarily long stream
        // whose metadata says to trim most of the frames.
        if raw_frames > max_frames + u64::from(rate) {
            return Err(TOO_LONG.into());
        }
        let audio = decoder
            .decode(&packet)
            .map_err(|error| format!("Cannot decode audio data: {error}"))?;
        if audio.spec().rate() != rate || audio.spec().channels().count() != channels {
            return Err("The audio changes sample rate or channel count partway through.".into());
        }
        let start = wave.len();
        let end = start + audio.byte_len_as::<i16>();
        if end > max_bytes {
            return Err(TOO_LONG.into());
        }
        wave.resize(end, 0);
        audio.copy_bytes_interleaved_as::<i16, _>(&mut wave[start..]);
        if cfg!(target_endian = "big") {
            for sample in wave[start..].as_chunks_mut::<2>().0 {
                sample.swap(0, 1);
            }
        }
    }
    let data_len = wave.len() - WAV_HEADER;
    if data_len == 0 {
        return Err("The file contains no playable audio.".into());
    }
    if expected_frames.is_some_and(|frames| frames != (data_len / frame_bytes) as u64) {
        return Err("The decoded audio does not match its declared duration.".into());
    }
    wave[..WAV_HEADER].copy_from_slice(&wave_header(rate, channels as u16, data_len as u32));
    Ok(wave)
}

fn validate_spec(rate: u32, channels: usize) -> Result<(), String> {
    if !(1..=MAX_RATE).contains(&rate) {
        return Err("Choose an audio file with a sample rate up to 192 kHz.".into());
    }
    if !(1..=2).contains(&channels) {
        return Err("Choose a mono or stereo audio file.".into());
    }
    Ok(())
}

fn validate_wave(input: &[u8]) -> Result<&[u8], String> {
    let Some(header) = input.first_chunk::<12>() else {
        return Err(BAD_WAV.into());
    };
    let riff_end = u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap())) + 8;
    if &header[8..12] != b"WAVE" || riff_end < 12 || riff_end > input.len() as u64 {
        return Err(BAD_WAV.into());
    }
    let input = &input[..riff_end as usize];
    let mut chunks = &input[12..];
    let mut frame_bytes = None;
    // Check container bounds and the format before handing it to the demuxer. A malformed
    // channel count otherwise enters packet-size arithmetic before the codec is created.
    while let Some(header) = chunks.first_chunk::<8>() {
        let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        chunks = &chunks[8..];
        let data = chunks.get(..len).ok_or(BAD_WAV)?;
        match &header[..4] {
            b"fmt " if frame_bytes.is_none() && data.len() >= 16 => {
                let tag = u16::from_le_bytes(data[..2].try_into().unwrap());
                if !matches!(tag, 1 | 3 | 6 | 7 | 0xfffe) {
                    return Err("Choose a PCM WAV or MP3 audio file.".into());
                }
                let channels = u16::from_le_bytes(data[2..4].try_into().unwrap()) as usize;
                let rate = u32::from_le_bytes(data[4..8].try_into().unwrap());
                validate_spec(rate, channels)?;
                let bits = u16::from_le_bytes(data[14..16].try_into().unwrap()) as usize;
                if !matches!(bits, 8 | 16 | 24 | 32 | 64) {
                    return Err(BAD_WAV.into());
                }
                frame_bytes = Some(channels * (bits / 8));
            }
            b"fmt " => return Err(BAD_WAV.into()),
            b"data" => {
                if frame_bytes.is_some_and(|width| len.is_multiple_of(width)) {
                    return Ok(input);
                }
                return Err(BAD_WAV.into());
            }
            _ => {}
        }
        chunks = chunks.get(len + (len & 1)..).ok_or(BAD_WAV)?;
    }
    Err(BAD_WAV.into())
}

fn mp3_audio(mut input: &[u8]) -> Result<&[u8], String> {
    // Strip ID3 tags without interpreting potentially large album art or other metadata.
    if input.starts_with(b"ID3") {
        let tag = input
            .first_chunk::<10>()
            .ok_or("The MP3 metadata is incomplete.")?;
        if !(2..=4).contains(&tag[3]) || tag[6..10].iter().any(|byte| byte & 0x80 != 0) {
            return Err("The MP3 metadata is invalid.".into());
        }
        let size = tag[6..10]
            .iter()
            .fold(0, |size, byte| (size << 7) | usize::from(*byte));
        let footer = if tag[3] == 4 && tag[5] & 0x10 != 0 {
            10
        } else {
            0
        };
        input = input
            .get(10 + size + footer..)
            .ok_or("The MP3 metadata is incomplete.")?;
    }
    if let Some(start) = input.len().checked_sub(128)
        && input[start..].starts_with(b"TAG")
    {
        input = &input[..start];
    }
    if input.len() < 4 || input[0] != 0xff || input[1] & 0xe6 != 0xe2 {
        return Err("Choose a WAV or MP3 audio file.".into());
    }
    Ok(input)
}

fn wave_header(rate: u32, channels: u16, data_bytes: u32) -> [u8; WAV_HEADER] {
    let frame_bytes = channels * 2;
    let mut header =
        *b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\x10\0data\0\0\0\0";
    header[4..8].copy_from_slice(&(36 + data_bytes).to_le_bytes());
    header[22..24].copy_from_slice(&channels.to_le_bytes());
    header[24..28].copy_from_slice(&rate.to_le_bytes());
    header[28..32].copy_from_slice(&(rate * u32::from(frame_bytes)).to_le_bytes());
    header[32..34].copy_from_slice(&frame_bytes.to_le_bytes());
    header[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    header
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(rate: u32, channels: u16, frames: usize, value: i16) -> Vec<u8> {
        let samples = frames * usize::from(channels);
        let mut wave = wave_header(rate, channels, (samples * 2) as u32).to_vec();
        wave.extend(std::iter::repeat_n(value.to_le_bytes(), samples).flatten());
        wave
    }

    fn mp3(frames: usize) -> Vec<u8> {
        let mut frame = [0; 417];
        // MPEG 1 Layer III, 128 kbps, 44.1 kHz, mono. Zero side info produces silence.
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0xc4]);
        let mut audio = b"ID3\x04\0\0\0\0\0\0".to_vec();
        audio.extend(std::iter::repeat_n(frame, frames).flatten());
        audio
    }

    #[test]
    fn enforces_five_seconds_for_wav_and_mp3() {
        let exact = wav(8000, 2, 40_000, -1234);
        assert_eq!(decode(&exact).unwrap(), exact);
        assert_eq!(decode(&wav(8000, 2, 40_001, 0)).unwrap_err(), TOO_LONG);
        let input = mp3(191);
        let canonical = decode(&input).unwrap();
        assert_eq!(canonical, wav(44_100, 1, 191 * 1152, 0));
        assert_eq!(decode(&mp3(192)).unwrap_err(), TOO_LONG);
    }

    #[test]
    fn rejects_invalid_or_incomplete_audio() {
        assert!(decode(b"an mp3 in name only").is_err());
        let mut broken = wav(8000, 1, 8, 1);
        broken.pop();
        assert!(decode(&broken).is_err());
        assert!(decode(&wav(8000, 1, 0, 0)).is_err());
        assert!(decode(&mp3(1)[..70]).is_err());
        let mut too_wide = wav(8000, 1, 8, 1);
        too_wide[22..24].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(decode(&too_wide).unwrap_err().contains("mono or stereo"));
    }

    #[test]
    fn rejects_resource_limits_before_writing() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("huge.wav");
        File::create(&input)
            .unwrap()
            .set_len(MAX_INPUT_BYTES + 1)
            .unwrap();
        let catalog =
            Catalog::new(&root.path().join("config.toml"), root.path().join("sounds")).unwrap();
        assert_eq!(catalog.import(&input).unwrap_err(), TOO_LARGE);
        assert!(
            decode(&wav(MAX_RATE + 1, 1, 8, 1))
                .unwrap_err()
                .contains("192 kHz")
        );
        assert!(!catalog.dir.exists());
    }

    #[test]
    fn catalogs_canonical_audio_by_content_and_configuration() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config.toml");
        let other = root.path().join("other.toml");
        #[cfg(target_os = "macos")]
        let catalog = Catalog::new(&config, root.path().join("Library/Sounds")).unwrap();
        #[cfg(not(target_os = "macos"))]
        let catalog = Catalog::for_config(&config).unwrap();
        let other = Catalog::new(&other, catalog.dir.clone()).unwrap();
        let original = root.path().join("ring_♪_响.wav");
        let copy = root.path().join("copy.wav");
        let distinct = root.path().join("beep.wav");
        let bytes = wav(8000, 1, 30, 42);
        fs::write(&original, &bytes).unwrap();
        fs::write(&copy, &bytes).unwrap();
        fs::write(&distinct, wav(8000, 1, 30, 43)).unwrap();
        #[cfg(target_os = "macos")]
        let ring = catalog.import(&original).unwrap();
        #[cfg(not(target_os = "macos"))]
        let ring = import(&config, &original).unwrap();
        let duplicate = catalog.import(&copy).unwrap();
        let beep = catalog.import(&distinct).unwrap();
        fs::write(catalog.dir.join("ambient.wav"), &bytes).unwrap();
        let lookalike = catalog.dir.join(format!(
            "{FILE_PREFIX}{}-1234567812345678-Other.wav",
            catalog.namespace
        ));
        fs::create_dir(&lookalike).unwrap();
        fs::remove_file(original).unwrap();

        assert_eq!(ring.path, duplicate.path);
        assert_eq!(fs::read(&ring.path).unwrap(), bytes);
        #[cfg(target_os = "macos")]
        let listed = catalog.list().unwrap();
        #[cfg(not(target_os = "macos"))]
        let listed = list(&config).unwrap();
        assert_eq!(
            listed.iter().map(|s| s.id).collect::<Vec<_>>(),
            [beep.id, ring.id]
        );
        assert_eq!(listed[1].label, "ring 响");
        assert!(other.list().unwrap().is_empty());
        assert_ne!(other.import(&copy).unwrap().path, ring.path);
        remove(&ring).unwrap();
        remove(&ring).unwrap();
        assert!(!ring.path.exists());
        let ids = |sounds: Vec<ImportedSound>| {
            sounds.into_iter().map(|sound| sound.id).collect::<Vec<_>>()
        };
        assert_eq!(ids(catalog.list().unwrap()), [beep.id]);
        assert_eq!(ids(other.list().unwrap()), [ring.id]);
    }
}
