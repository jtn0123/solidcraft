// tr! embeds the position in the combined catalog. Recount it when any source changes.
fn main() {
    println!("cargo:rerun-if-changed=../../assets/locales");
    println!("cargo:rerun-if-changed=../ui-text/locales");
}
