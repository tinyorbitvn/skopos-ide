//! Amazon EKS (web spec §5.11): the pod's AWS credentials, the EKS token made from them, and
//! the cluster's address and CA from EKS DescribeCluster.

pub mod credentials;
pub mod eks;
mod sts;
