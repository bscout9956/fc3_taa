use std::io::Write;
static mut V: u32 = 0;
fn main() {
    unsafe {
        println!("{:x}", &raw const V as usize);
        std::io::stdout().flush().unwrap();
        loop {
            let next = std::ptr::read_volatile(&raw const V).wrapping_add(1);
            std::ptr::write_volatile(&raw mut V, next);
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}
