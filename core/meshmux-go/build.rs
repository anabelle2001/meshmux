// Links libmeshmux_go when MESHMUX_GO_LIB_DIR points at it (scripts/build-go.sh
// puts it in build/go/<abi>/). Without it the crate still type-checks, but
// final binaries that use it won't link.
fn main() {
    println!("cargo:rustc-check-cfg=cfg(meshmux_go_linked)");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        return; // loaded at run time
    }
    println!("cargo:rerun-if-env-changed=MESHMUX_GO_LIB_DIR");
    if let Ok(dir) = std::env::var("MESHMUX_GO_LIB_DIR") {
        println!("cargo:rustc-link-search=native={dir}");
        println!("cargo:rustc-link-lib=dylib=meshmux_go");
        println!("cargo:rustc-cfg=meshmux_go_linked");
    } else {
        println!("cargo:warning=MESHMUX_GO_LIB_DIR is not set; libmeshmux_go will not be linked");
    }
}
