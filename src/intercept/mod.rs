//! The D3D11/DXGI interception layer: vtable hooks, thunk detours, the DXGI
//! export patch, and the proxy dispatch entry point.

pub(crate) mod dxgi_patch;
pub(crate) mod hooks;
pub(crate) mod proxy;
pub(crate) mod thunks;