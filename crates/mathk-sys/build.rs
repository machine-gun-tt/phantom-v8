fn main() {
    let mut build = cc::Build::new();
    build
        .include("csrc")
        .file("csrc/branred.c")
        .file("csrc/s_sin.c")
        .file("csrc/sincostab.c");

    if build.get_compiler().is_like_msvc() {
        build
            .flag("/fp:strict")
            .flag("/O2")
            .warnings(false)
            .define("_CRT_SECURE_NO_WARNINGS", None);
    } else {
        build
            .flag("-ffp-contract=off")
            .flag("-fno-fast-math")
            .flag("-O2")
            .flag("-std=c11");
    }

    build.compile("mathk");
    println!("cargo:rerun-if-changed=csrc");
}
