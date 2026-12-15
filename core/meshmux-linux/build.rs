// Let the binary find libmeshmux_go.so next to itself, or in ../lib when installed.
fn main() {
    println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN:$ORIGIN/../lib");
}
