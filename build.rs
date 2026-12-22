//! Embeds the Windows application manifest: Common Controls v6 and
//! per-monitor DPI awareness. Needs neither rc.exe nor windres.

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest::embed_manifest(embed_manifest::new_manifest("PulseTray")).expect("unable to embed manifest");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
