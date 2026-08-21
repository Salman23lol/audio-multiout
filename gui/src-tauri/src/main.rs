// Windows: no console window behind the GUI in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    audio_multiout_gui_lib::run()
}
