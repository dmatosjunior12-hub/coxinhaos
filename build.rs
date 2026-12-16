// memory.x nao e rastreado pelo cargo: sem isto, editar o mapa de memoria
// nao dispara relink (linker usaria a copia velha e os ASSERTs nao rodariam).
fn main() {
    println!("cargo:rerun-if-changed=memory.x");
}
