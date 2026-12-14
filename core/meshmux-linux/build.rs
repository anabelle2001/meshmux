// Let the binary find libmeshmux_go.so next to itself.
fn main() {
    println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
}
