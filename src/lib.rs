//! WavPack for Popamp: a decoder plug-in for `.wv` files, through the
//! pure-Rust [symphonia-codec-wavpack](https://crates.io/crates/symphonia-codec-wavpack). The
//! calls are described in
//! [popamp-plugin-api](https://github.com/popamp/popamp-plugin-api).

pub mod blocks;
pub mod input;
pub mod tags;
pub mod track;

#[cfg(target_arch = "wasm32")]
mod plugin {
    use crate::input::Input;
    use crate::track::Track;
    use extism_pdk::*;
    use popamp_plugin_api::{FileInfo, Range, Stream, Version, VERSION};
    use std::cell::RefCell;

    // Declared by hand, not with `#[host_fn]`: that keeps each piece the
    // player hands over until the call ends, and a seek reads the file
    // from its start in one call, which would run out of memory.
    #[link(wasm_import_module = "extism:host/user")]
    extern "C" {
        fn popamp_input(range: u64) -> u64;
    }

    fn fetch(offset: u64, length: u32) -> Result<Vec<u8>, String> {
        let range = Memory::new(&Json(Range { offset, length })).map_err(|e| e.to_string())?;
        let piece = Memory::from(unsafe { popamp_input(range.offset()) });
        range.free();
        let bytes = piece.to_vec();
        piece.free();
        Ok(bytes)
    }

    thread_local! {
        /// The file this instance plays; the player gives each its own.
        static TRACK: RefCell<Option<Track>> = const { RefCell::new(None) };
    }

    fn failed(e: String) -> WithReturnCode<Error> {
        WithReturnCode::new(Error::msg(e), 1)
    }

    fn with_track<T>(f: impl FnOnce(&mut Track) -> Result<T, String>) -> FnResult<T> {
        TRACK.with_borrow_mut(|t| f(t.as_mut().ok_or("no file is open")?)).map_err(failed)
    }

    #[plugin_fn]
    pub fn api_version(_: String) -> FnResult<Json<Version>> {
        Ok(Json(VERSION))
    }

    #[plugin_fn]
    pub fn open_file(Json(file): Json<FileInfo>) -> FnResult<Json<Stream>> {
        let (track, stream) =
            Track::open(Input::new(file.size, fetch as fn(u64, u32) -> Result<Vec<u8>, String>), file.size).map_err(failed)?;
        TRACK.set(Some(track));
        Ok(Json(stream))
    }

    #[plugin_fn]
    pub fn decode(_: Vec<u8>) -> FnResult<Vec<u8>> {
        with_track(|t| t.next_block()).map(|block| popamp_plugin_api::bytes_of(&block))
    }

    #[plugin_fn]
    pub fn seek(Json(ms): Json<u64>) -> FnResult<Json<u64>> {
        with_track(|t| t.seek(ms)).map(Json)
    }
}
