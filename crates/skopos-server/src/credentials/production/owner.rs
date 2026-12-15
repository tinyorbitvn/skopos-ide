//! Which replica does a cluster's credential jobs (decision 6 of the F1 brief). Until package
//! J, every replica does every cluster's jobs: two replicas renewing one token is harmless by
//! design (spec 5.9), the last write stays and both tokens are valid. Package J replaces this
//! body with its split; every job asks here and nowhere else.

/// True when the replica `replica` (`POD_NAME`; `None` outside a pod) does the jobs of the
/// cluster `cluster`.
pub fn does_cluster_jobs(_replica: Option<&str>, _cluster: &str) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_replica_does_every_cluster_until_package_j() {
        assert!(does_cluster_jobs(Some("skopos-web-0"), "alpha"));
        assert!(does_cluster_jobs(Some("skopos-web-1"), "alpha"));
        assert!(does_cluster_jobs(None, "beta"));
    }
}
