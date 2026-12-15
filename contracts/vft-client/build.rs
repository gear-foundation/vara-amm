use sails_client_gen::ClientGenerator;
use std::{env, path::PathBuf};

fn main() {
    // Deployed tokens implement the string-routed VFT interface at standards/ac8dfdc4.
    let idl = PathBuf::from("extended_vft_client.idl");
    println!("cargo:rerun-if-changed={}", idl.display());
    ClientGenerator::from_idl_path(&idl)
        .generate_to(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("vft.rs"))
        .unwrap();
}
