use crate::{Cap, Response, Transport};

const LEFT_OUT: &str = "updates are left out of this build";

pub struct Https;

impl Https {
    pub fn new() -> Result<Self, String> {
        Err(LEFT_OUT.into())
    }
}

impl Transport for Https {
    fn get(&self, _: &str, _: Cap) -> Result<Response, String> {
        Err(LEFT_OUT.into())
    }
}
