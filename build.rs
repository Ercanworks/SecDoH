fn main() {
    // Exe simgesi (Gezgin, görev çubuğu kısayolu).
    embed_resource::compile("assets/secdoh.rc", embed_resource::NONE).manifest_optional().unwrap();
}
