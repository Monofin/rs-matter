/*
 *
 *    Copyright (c) 2026 Project CHIP Authors
 *
 *    Licensed under the Apache License, Version 2.0 (the "License");
 *    you may not use this file except in compliance with the License.
 *    You may obtain a copy of the License at
 *
 *        http://www.apache.org/licenses/LICENSE-2.0
 *
 *    Unless required by applicable law or agreed to in writing, software
 *    distributed under the License is distributed on an "AS IS" BASIS,
 *    WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 *    See the License for the specific language governing permissions and
 *    limitations under the License.
 */

//! An endpoint added to - or removed from - a node while it serves reaches the
//! existing subscriptions, the way a Matter Bridge exposes a newly bridged device.

use rs_matter::crypto::{test_only_crypto, Crypto};
use rs_matter::dm::clusters::app::on_off::test::TestOnOffDeviceLogic;
use rs_matter::dm::clusters::app::on_off::NoLevelControl;
use rs_matter::dm::clusters::desc::{self, ClusterHandler as _, DescHandler};
use rs_matter::dm::devices::DEV_TYPE_ON_OFF_LIGHT;
use rs_matter::dm::DmError;
use rs_matter::dm::{
    Async, AsyncHandler, ChainedHandler, Dataver, Endpoint, HandlerContext, InvokeContext,
    InvokeReply, LifecycleOp, MatchContext, ReadContext, ReadReply, SharedDynamicNode,
    WriteContext,
};
use rs_matter::error::Error;
use rs_matter::im::{GenericPath, ImStatusCode, StatusResp, SubscribeResp};
use rs_matter::utils::sync::Notification;
use rs_matter::{clusters, devices};

use crate::attr_data_path;
use crate::common::e2e::im::handler::E2eTestHandler;
use crate::common::e2e::im::{ReplyProcessor, TestReportDataMsg, TestSubscribeReq};
use crate::common::e2e::new_default_runner;
use crate::common::e2e::test::E2eTest;
use crate::common::e2e::tlv::TLVTest;
use crate::common::init_env_logger;

use rs_matter::im::AttrPath;

/// The endpoint the tests add while the node serves.
const ADDED: Endpoint<'static> = Endpoint::new(
    2,
    devices!(DEV_TYPE_ON_OFF_LIGHT),
    clusters!(DescHandler::CLUSTER),
);

/// `Descriptor::PartsList` on every endpoint.
const PARTS_LISTS: GenericPath = GenericPath::new(
    None,
    Some(desc::DescHandler::CLUSTER.id),
    Some(desc::AttributeId::PartsList as u32),
);

const fn parts_list(endpoint: u16) -> GenericPath {
    GenericPath::new(
        Some(endpoint),
        Some(desc::DescHandler::CLUSTER.id),
        Some(desc::AttributeId::PartsList as u32),
    )
}

/// What the background task of the test data model does next.
#[derive(Clone, Copy)]
enum Change {
    Add,
    Remove,
}

/// Adds or removes [`ADDED`] from its `run` hook when told to, with the
/// notifier of the running data model, as a bridge would when a bridged
/// device appears or goes away.
struct Changer<'a> {
    node: &'a SharedDynamicNode<'static, 8>,
    change: &'a Notification,
    next: &'a std::sync::Mutex<Change>,
}

impl AsyncHandler for Changer<'_> {
    async fn read(&self, _ctx: impl ReadContext, _reply: impl ReadReply) -> Result<(), DmError> {
        unreachable!()
    }

    async fn write(&self, _ctx: impl WriteContext) -> Result<(), DmError> {
        unreachable!()
    }

    async fn invoke(
        &self,
        _ctx: impl InvokeContext,
        _reply: impl InvokeReply,
    ) -> Result<(), DmError> {
        unreachable!()
    }

    fn bump_dataver(&self, _ctx: impl MatchContext) {}

    fn lifecycle(&self, _ctx: impl HandlerContext, _op: LifecycleOp) -> Result<(), Error> {
        Ok(())
    }

    async fn run(&self, ctx: impl HandlerContext) -> Result<(), Error> {
        loop {
            self.change.wait().await;

            match *self.next.lock().unwrap() {
                Change::Add => assert!(self.node.add(ADDED, &ctx).is_ok()),
                Change::Remove => assert!(self.node.remove(ADDED.id, &ctx).is_some()),
            }
        }
    }
}

#[test]
fn test_added_and_removed_endpoints_reach_the_subscription() {
    init_env_logger();

    let im = new_default_runner();
    im.add_default_acl();

    let node = SharedDynamicNode::<'static, 8>::new();
    for endpoint in E2eTestHandler::<TestOnOffDeviceLogic, NoLevelControl>::NODE.endpoints {
        node.add_initial(endpoint.clone()).unwrap();
    }

    let change = Notification::new();
    let next = std::sync::Mutex::new(Change::Add);

    let handler = im.handler();
    let crypto = test_only_crypto();
    let mut rand = crypto.rand().unwrap();
    let data_model = (
        &node,
        ChainedHandler::new_with_matcher(
            |e: u16, c: u32| e == ADDED.id && c == DescHandler::CLUSTER.id,
            Async(DescHandler::new(Dataver::new_rand(&mut rand)).adapt()),
            ChainedHandler::new_with_matcher(
                |_: u16, _: u32| false,
                Changer {
                    node: &node,
                    change: &change,
                    next: &next,
                },
                &handler,
            ),
        ),
    );

    let input = &[AttrPath::from_gp(&PARTS_LISTS)];

    im.test_all(
        &data_model,
        [
            // Priming: the root lists endpoint 1; endpoint 1 lists nothing
            &TLVTest::subscribe(
                TestSubscribeReq {
                    min_int_floor: 0,
                    max_int_ceil: 1,
                    ..TestSubscribeReq::reqs(input)
                },
                TestReportDataMsg {
                    subscription_id: Some(1),
                    attr_reports: Some(&[
                        attr_data_path!(parts_list(0), Some(&[1u16].as_slice())),
                        attr_data_path!(parts_list(1), Some(&[0u16; 0].as_slice())),
                    ]),
                    ..Default::default()
                },
                ReplyProcessor::remove_attr_dataver,
            ) as &dyn E2eTest,
            &TLVTest {
                delay_ms: Some(1),
                ..TLVTest::subscribe_final(
                    StatusResp {
                        status: ImStatusCode::Success,
                        ..Default::default()
                    },
                    SubscribeResp::new(1, 40),
                    ReplyProcessor::none,
                )
            },
            // Endpoint 2 is added: the root's PartsList gains it, and the
            // wildcard path now also covers endpoint 2's own PartsList
            &TLVTest::subscription_report(
                || {
                    *next.lock().unwrap() = Change::Add;
                    change.notify();
                    Ok(())
                },
                TestReportDataMsg {
                    subscription_id: Some(1),
                    attr_reports: Some(&[
                        attr_data_path!(parts_list(0), Some(&[1u16, 2].as_slice())),
                        attr_data_path!(parts_list(1), Some(&[0u16; 0].as_slice())),
                        attr_data_path!(parts_list(2), Some(&[0u16; 0].as_slice())),
                    ]),
                    ..Default::default()
                },
                ReplyProcessor::remove_attr_dataver,
                StatusResp {
                    status: ImStatusCode::Success,
                    ..Default::default()
                },
            ),
            // Endpoint 2 is removed: the root's PartsList loses it again
            &TLVTest::subscription_report(
                || {
                    *next.lock().unwrap() = Change::Remove;
                    change.notify();
                    Ok(())
                },
                TestReportDataMsg {
                    subscription_id: Some(1),
                    attr_reports: Some(&[
                        attr_data_path!(parts_list(0), Some(&[1u16].as_slice())),
                        attr_data_path!(parts_list(1), Some(&[0u16; 0].as_slice())),
                    ]),
                    ..Default::default()
                },
                ReplyProcessor::remove_attr_dataver,
                StatusResp {
                    status: ImStatusCode::Success,
                    ..Default::default()
                },
            ),
        ],
    );
}
