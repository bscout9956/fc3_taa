use std::io::Write;
static mut V: u32 = 0;
fn main() {
    unsafe {
        let addr = &raw const V as usize;
        println!("addr={:x}", addr);
        std::io::stdout().flush().unwrap();
        for i in 0..10 {
            let next = std::ptr::read_volatile(&raw const V).wrapping_add(1);
            std::ptr::write_volatile(&raw mut V, next);
            println!("val={:x}", std::ptr::read_volatile(&raw const V));
            std::io::stdout().flush().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}
