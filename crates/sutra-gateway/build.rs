fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto/push.proto");
    println!("cargo:rerun-if-changed=migrations");
    let fds = protox::compile(["proto/push.proto"], ["proto"])?;
    prost_build::compile_fds(fds)?;
    Ok(())
}
