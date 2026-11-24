use nu_plugin::{MsgPackSerializer, serve_plugin};
use nu_plugin_sieve::SievePlugin;

fn main() {
    serve_plugin(&SievePlugin, MsgPackSerializer);
}
