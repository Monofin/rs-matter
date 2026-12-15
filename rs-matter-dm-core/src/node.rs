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

use core::fmt;

use crate::utils::cell::RefCell;

use crate::utils::init::{init, Init};
use crate::utils::storage::Vec;
use crate::utils::sync::blocking::Mutex;
use crate::ROOT_ENDPOINT_ID;
use crate::{AttrChangeNotifier, Endpoint, Metadata};

use super::{ClusterId, EndptId};

/// The ID of the Descriptor cluster.
const DESCRIPTOR_CLUSTER_ID: ClusterId = 0x001D;
/// The ID of the `PartsList` attribute of the Descriptor cluster.
const DESCRIPTOR_PARTS_LIST_ATTR_ID: u32 = 0x0003;

/// The ID of the Access Control cluster.
const ACCESS_CONTROL_CLUSTER_ID: ClusterId = 0x001F;
/// The `AUXILIARY` feature bit of the Access Control cluster.
const ACCESS_CONTROL_FEATURE_AUXILIARY: u32 = 0x04;

/// The main Matter metadata type describing a Matter Node.
///
/// # Invariants
///
/// 1. Endpoints must be in **strictly increasing order** of `Endpoint::id`.
/// 2. Per-endpoint shape is **stable for the endpoint's lifetime**.
///    Once an endpoint with a given id has been added to a `Node`, its
///    `clusters` slice and each cluster's attribute / command / event
///    lists must not change. Whole endpoints may still be added or
///    removed at runtime. Mutating a cluster's attribute or server
///    list is a change to F-quality metadata (Matter Core spec
///    `AttributeList` / `ServerList`) and must be
///    accompanied by a `ConfigurationVersion` bump, which in practice
///    means a restart of the `rs-matter` service and likely - of the
///    whole process anyway.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Node<'a> {
    /// The endpoints of the (one and only) node in the Interaction & Data Model.
    ///
    /// See the [`Node`] type-level docs for the invariants this slice
    /// must satisfy.
    pub endpoints: &'a [Endpoint<'a>],
}

impl<'a> Node<'a> {
    /// Create a new node with the given endpoints.
    pub const fn new(endpoints: &'a [Endpoint<'a>]) -> Self {
        Self { endpoints }
    }

    /// Return a reference to the endpoint with the given ID, if it exists.
    pub fn endpoint(&self, id: EndptId) -> Option<&Endpoint<'a>> {
        self.endpoints.iter().find(|endpoint| endpoint.id == id)
    }

    /// Return true if the node metadata advertises the `AUXILIARY` feature, which
    /// indicates that the node has a feature (e.g. a Groupcast cluster) that
    /// synthesizes auxiliary ACL entries and requires the special access-control
    /// behavior mandated by the Matter Core spec for nodes with the feature.
    pub fn aux_acl_enabled(&self) -> bool {
        self.endpoint(ROOT_ENDPOINT_ID)
            .and_then(|endpoint| endpoint.cluster(ACCESS_CONTROL_CLUSTER_ID))
            .is_some_and(|cluster| cluster.feature_map & ACCESS_CONTROL_FEATURE_AUXILIARY != 0)
    }
}

impl core::fmt::Display for Node<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "node:")?;
        for (index, endpoint) in self.endpoints.iter().enumerate() {
            writeln!(f, "endpoint {}: {}", index, endpoint)?;
        }

        write!(f, "")
    }
}

/// A dynamic node that can be modified at runtime.
pub struct DynamicNode<'a, const N: usize> {
    endpoints: Vec<Endpoint<'a>, N>,
}

impl<'a, const N: usize> DynamicNode<'a, N> {
    /// Create a new dynamic node.
    pub const fn new() -> Self {
        Self {
            endpoints: Vec::new(),
        }
    }

    /// Return an in-place initializer for `DynamicNode`.
    pub fn init() -> impl Init<Self> {
        init!(Self {
            endpoints <- Vec::init(),
        })
    }

    /// Return a static node view of the dynamic node.
    ///
    /// Necessary, because the `Metadata` trait needs a `Node` type
    pub fn node(&self) -> Node<'_> {
        Node {
            endpoints: &self.endpoints,
        }
    }

    /// Add an endpoint to the dynamic node.
    ///
    /// The endpoint is inserted so that [`Node::endpoints`] stays
    /// sorted by id (see the [`Node`] invariants).
    pub fn add(&mut self, endpoint: Endpoint<'a>) -> Result<(), Endpoint<'a>> {
        match self.endpoints.iter().position(|ep| ep.id >= endpoint.id) {
            Some(i) if self.endpoints[i].id == endpoint.id => Err(endpoint),
            Some(i) => self.endpoints.insert(i, endpoint),
            None => self.endpoints.push(endpoint),
        }
    }

    /// Remove an endpoint from the dynamic node.
    ///
    /// Uses an order-preserving `remove` (rather than `swap_remove`)
    /// to keep [`Node::endpoints`] sorted by id.
    pub fn remove(&mut self, endpoint_id: u16) -> Option<Endpoint<'a>> {
        let index = self.endpoints.iter().position(|ep| ep.id == endpoint_id)?;
        Some(self.endpoints.remove(index))
    }
}

impl<const N: usize> core::fmt::Display for DynamicNode<'_, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.node().fmt(f)
    }
}

impl<'a, const N: usize> Default for DynamicNode<'a, N> {
    fn default() -> Self {
        Self::new()
    }
}

/// A [`DynamicNode`] that a running data model serves while endpoints are
/// added to or removed from it.
///
/// This is how a Matter Bridge exposes a bridged device that appeared after
/// the node started serving - or retires one that went away - without a
/// restart (Matter Core spec, "Bridge for non-Matter devices": the node's
/// Descriptor `PartsList` attributes list the bridged endpoints).
///
/// Use it (or a reference to it) as the [`Metadata`] half of the data model.
/// The node is locked only for the duration of each synchronous
/// [`Metadata::access`] call, never across an await point.
///
/// [`add`](Self::add) and [`remove`](Self::remove) take the change notifier
/// of the running data model - e.g. the `HandlerContext` passed to a
/// handler's `run` method - and raise the notifications that make every
/// subscriber see the change in its next report:
/// - the new endpoint's attributes (`notify_endpoint_changed`), so a
///   wildcard subscription reports them;
/// - `Descriptor::PartsList` of every other endpoint that has a Descriptor:
///   which endpoints list the changed one as a part is decided by each
///   endpoint's Descriptor handler (e.g. the root and the aggregator).
///
/// The shape of an endpoint must not change while it is in the node (see
/// the [`Node`] invariants): to change it, remove it and add it back under a
/// new ID, or restart and bump `ConfigurationVersion`.
pub struct SharedDynamicNode<'a, const N: usize> {
    node: Mutex<RefCell<DynamicNode<'a, N>>>,
}

impl<'a, const N: usize> SharedDynamicNode<'a, N> {
    /// Create a new, empty shared dynamic node.
    pub const fn new() -> Self {
        Self {
            node: Mutex::new(RefCell::new(DynamicNode::new())),
        }
    }

    /// Return an in-place initializer for `SharedDynamicNode`.
    pub fn init() -> impl Init<Self> {
        init!(Self {
            node <- Mutex::init(RefCell::init(DynamicNode::init())),
        })
    }

    /// Add an endpoint before the data model runs, raising no notifications.
    ///
    /// Return the endpoint back if one with the same ID already exists or
    /// if the node is full.
    pub fn add_initial(&self, endpoint: Endpoint<'a>) -> Result<(), Endpoint<'a>> {
        self.node.lock(|node| node.borrow_mut().add(endpoint))
    }

    /// Add an endpoint to the serving node and notify the subscribers.
    ///
    /// Return the endpoint back - and notify nothing - if one with the same
    /// ID already exists or if the node is full.
    pub fn add<N2: AttrChangeNotifier>(
        &self,
        endpoint: Endpoint<'a>,
        notify: &N2,
    ) -> Result<(), Endpoint<'a>> {
        let endpoint_id = endpoint.id;

        self.add_initial(endpoint)?;

        // Notify only after the lock is released: the notifier reads the
        // node metadata back to bump the data versions of the new endpoint.
        notify.notify_endpoint_changed(endpoint_id);
        self.notify_parts_lists(endpoint_id, notify);

        Ok(())
    }

    /// Remove an endpoint from the serving node and notify the subscribers.
    ///
    /// Return the removed endpoint, or `None` - notifying nothing - if the
    /// node has no endpoint with that ID.
    pub fn remove<N2: AttrChangeNotifier>(
        &self,
        endpoint_id: EndptId,
        notify: &N2,
    ) -> Option<Endpoint<'a>> {
        let endpoint = self
            .node
            .lock(|node| node.borrow_mut().remove(endpoint_id))?;

        self.notify_parts_lists(endpoint_id, notify);

        Some(endpoint)
    }

    /// Notify `PartsList` of every endpoint other than `changed` that has a
    /// Descriptor cluster.
    fn notify_parts_lists<N2: AttrChangeNotifier>(&self, changed: EndptId, notify: &N2) {
        let mut index = 0;

        // One endpoint at a time, so the lock is not held while notifying.
        while let Some(found) = self.access(|node| {
            node.endpoints.get(index).map(|endpoint| {
                (endpoint.id != changed
                    && endpoint
                        .clusters
                        .iter()
                        .any(|cluster| cluster.id == DESCRIPTOR_CLUSTER_ID))
                .then_some(endpoint.id)
            })
        }) {
            if let Some(endpoint_id) = found {
                notify.notify_attr_changed(
                    endpoint_id,
                    DESCRIPTOR_CLUSTER_ID,
                    DESCRIPTOR_PARTS_LIST_ATTR_ID,
                );
            }

            index += 1;
        }
    }
}

impl<const N: usize> Default for SharedDynamicNode<'_, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Metadata for SharedDynamicNode<'_, N> {
    fn access<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&Node<'_>) -> R,
    {
        self.node.lock(|node| f(&node.borrow().node()))
    }
}

pub trait AuxAclCheck {
    /// Return true if the metadata advertises the `AUXILIARY` feature, which
    /// indicates that the node has a feature (e.g. a Groupcast cluster) that
    /// synthesizes auxiliary ACL entries and requires the special access-control
    /// behavior mandated by the Matter Core spec for nodes with the feature.
    fn aux_acl_enabled(&self) -> bool;
}

impl<T> AuxAclCheck for T
where
    T: Metadata,
{
    fn aux_acl_enabled(&self) -> bool {
        self.access(|node| node.aux_acl_enabled())
    }
}

#[cfg(test)]
mod tests {
    use core::cell::RefCell;

    use crate::{AttrChangeNotifier, AttrId, Cluster, ClusterId, Endpoint, EndptId, Metadata};

    use super::{SharedDynamicNode, DESCRIPTOR_CLUSTER_ID, DESCRIPTOR_PARTS_LIST_ATTR_ID};

    /// A cluster with no attributes, commands or events.
    const fn cluster(id: u32) -> Cluster<'static> {
        Cluster::new(
            id,
            1,
            0,
            &[],
            &[],
            &[],
            |_, _, _| true,
            |_, _, _| true,
            |_, _, _| true,
        )
    }

    const DESC: Cluster<'static> = cluster(DESCRIPTOR_CLUSTER_ID);
    const ON_OFF: Cluster<'static> = cluster(0x0006);

    const ROOT: Endpoint<'static> = Endpoint::new(0, &[], &[DESC]);
    const AGGREGATOR: Endpoint<'static> = Endpoint::new(1, &[], &[DESC]);
    const LAMP: Endpoint<'static> = Endpoint::new(2, &[], &[DESC, ON_OFF]);
    const NO_DESCRIPTOR: Endpoint<'static> = Endpoint::new(3, &[], &[ON_OFF]);
    const NEW_LAMP: Endpoint<'static> = Endpoint::new(5, &[], &[DESC, ON_OFF]);

    #[derive(Debug, PartialEq, Eq)]
    enum Change {
        Attr(EndptId, ClusterId, AttrId),
        Endpoint(EndptId, usize),
    }

    /// Records the notifications. Like the interaction model, it reads the node
    /// back on `notify_endpoint_changed`, which must not find the node locked.
    struct Recorder<'n> {
        node: &'n SharedDynamicNode<'static, 8>,
        changes: RefCell<std::vec::Vec<Change>>,
    }

    impl AttrChangeNotifier for Recorder<'_> {
        fn notify_attr_changed(
            &self,
            endpoint_id: EndptId,
            cluster_id: ClusterId,
            attr_id: AttrId,
        ) {
            self.changes
                .borrow_mut()
                .push(Change::Attr(endpoint_id, cluster_id, attr_id));
        }

        fn notify_cluster_changed(&self, _endpoint_id: EndptId, _cluster_id: ClusterId) {
            unreachable!()
        }

        fn notify_endpoint_changed(&self, endpoint_id: EndptId) {
            let clusters = self.node.access(|node| {
                node.endpoint(endpoint_id)
                    .map_or(0, |endpoint| endpoint.clusters.len())
            });

            self.changes
                .borrow_mut()
                .push(Change::Endpoint(endpoint_id, clusters));
        }

        fn notify_all_changed(&self) {
            unreachable!()
        }
    }

    fn node() -> SharedDynamicNode<'static, 8> {
        let node = SharedDynamicNode::new();

        for endpoint in [LAMP, ROOT, NO_DESCRIPTOR, AGGREGATOR] {
            node.add_initial(endpoint).unwrap();
        }

        node
    }

    fn ids(node: &SharedDynamicNode<'static, 8>) -> std::vec::Vec<EndptId> {
        node.access(|node| node.endpoints.iter().map(|endpoint| endpoint.id).collect())
    }

    const fn parts_list(endpoint_id: EndptId) -> Change {
        Change::Attr(
            endpoint_id,
            DESCRIPTOR_CLUSTER_ID,
            DESCRIPTOR_PARTS_LIST_ATTR_ID,
        )
    }

    #[test]
    fn initial_endpoints_are_served_in_id_order() {
        assert_eq!(ids(&node()), [0, 1, 2, 3]);
    }

    #[test]
    fn add_serves_the_endpoint_then_reports_it_and_the_parts_lists() {
        let node = node();
        let recorder = Recorder {
            node: &node,
            changes: Default::default(),
        };

        node.add(NEW_LAMP, &recorder).unwrap();

        assert_eq!(ids(&node), [0, 1, 2, 3, 5]);
        assert_eq!(
            recorder.changes.into_inner(),
            [
                // Its clusters were visible when its data versions were bumped
                Change::Endpoint(5, 2),
                parts_list(0),
                parts_list(1),
                parts_list(2),
            ]
        );
    }

    #[test]
    fn add_of_an_existing_id_changes_and_reports_nothing() {
        let node = node();
        let recorder = Recorder {
            node: &node,
            changes: Default::default(),
        };

        let refused = node.add(Endpoint::new(2, &[], &[ON_OFF]), &recorder);

        assert_eq!(refused.map_err(|endpoint| endpoint.clusters.len()), Err(1));
        assert_eq!(
            node.access(|node| node.endpoint(2).unwrap().clusters.len()),
            2
        );
        assert!(recorder.changes.into_inner().is_empty());
    }

    #[test]
    fn add_to_a_full_node_changes_and_reports_nothing() {
        let node = SharedDynamicNode::<'static, 1>::new();
        node.add_initial(ROOT).unwrap();

        let recorder = Recorder {
            node: &self::node(),
            changes: Default::default(),
        };

        assert!(node.add(NEW_LAMP, &recorder).is_err());
        assert_eq!(node.access(|node| node.endpoints.len()), 1);
        assert!(recorder.changes.into_inner().is_empty());
    }

    #[test]
    fn remove_reports_the_remaining_parts_lists() {
        let node = node();
        let recorder = Recorder {
            node: &node,
            changes: Default::default(),
        };

        assert_eq!(
            node.remove(2, &recorder).map(|endpoint| endpoint.id),
            Some(2)
        );
        assert_eq!(ids(&node), [0, 1, 3]);
        assert_eq!(
            recorder.changes.into_inner(),
            [parts_list(0), parts_list(1)]
        );
    }

    #[test]
    fn remove_of_an_unknown_id_reports_nothing() {
        let node = node();
        let recorder = Recorder {
            node: &node,
            changes: Default::default(),
        };

        assert!(node.remove(9, &recorder).is_none());
        assert_eq!(ids(&node), [0, 1, 2, 3]);
        assert!(recorder.changes.into_inner().is_empty());
    }
}
