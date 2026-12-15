use sails_rs::ClientGenerator;
use std::{env, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let idl = out.join("pair.idl");
    sails_rs::generate_idl_to_file::<pair_app::PairProgram>(Some("Pair"), &idl).unwrap();
    ClientGenerator::from_idl_path(&idl)
        .with_mocks("mocks")
        .generate_to(out.join("pair_client.rs"))
        .unwrap();
}
