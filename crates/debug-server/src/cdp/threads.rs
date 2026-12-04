//! Threads: the call stacks (the DS has no OS whose threads to list).

use nds_debug::stack;
use tonic::{Request, Response};

use super::{Cdp, Reply, cpu};
use crate::proto::{self as cdp, threads_server::Threads};

#[tonic::async_trait]
impl Threads for Cdp {
    async fn list(
        &self,
        request: Request<cdp::ListThreadsRequest>,
    ) -> Reply<cdp::ListThreadsReply> {
        cpu(&request.into_inner().cpu)?;
        Ok(Response::new(cdp::ListThreadsReply { threads: Vec::new() }))
    }

    async fn call_stack(
        &self,
        request: Request<cdp::CallStackRequest>,
    ) -> Reply<cdp::CallStackReply> {
        let request = request.into_inner();
        let cpu = cpu(&request.cpu)?;
        if !request.thread.is_empty() {
            return Err(tonic::Status::not_found("the DS has no threads to name"));
        }
        let frames = self.host.call(move |m| stack::call_stack(&mut m.nds, cpu)).await?;
        let frames = frames
            .iter()
            .map(|f| cdp::StackFrame {
                pc: u64::from(f.pc),
                sp: u64::from(f.sp),
                function: f.function.map(u64::from),
                function_name: String::new(),
                frame_size: f.size,
            })
            .collect();
        Ok(Response::new(cdp::CallStackReply { frames }))
    }
}
