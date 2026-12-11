# skopos-web-target

Install this chart on each target cluster. It grants the SkoposIDE web edition server the right to impersonate people and groups, and, for the `serviceAccountToken` kind, makes the ServiceAccount the server signs in with.

| Object | Name | When |
|---|---|---|
| Namespace | `skopos-web` | `credential.kind` is `serviceAccountToken` and `createNamespace` is true |
| ServiceAccount | `skopos-web` in `skopos-web` | `serviceAccountToken` |
| Role and RoleBinding | `skopos-web-token` in `skopos-web` | `serviceAccountToken`: create a token for that ServiceAccount only |
| ClusterRole | `skopos-web-impersonate` | always: `impersonate` on `users` and on the `groups` you list |
| ClusterRoleBinding | `skopos-web-impersonate` | always: to the ServiceAccount, or to `subject` |

A credential that can impersonate any user is close to cluster-admin on that cluster, because RBAC cannot narrow user names by pattern. Set `users` to limit it when the cluster needs a tighter rule.

```sh
helm install skopos-web-target oci://ghcr.io/tinyorbitvn/charts/skopos-web-target \
  --set 'groups={oidc:platform-team,oidc:team-a}'
kubectl -n skopos-web create token skopos-web --duration=24h
```

The token goes into the `token` key of the cluster's registry Secret (`skopos-web` chart, `clusters`), with the cluster's `server` and CA. For a cloud identity (`aws`, `azure`, `gcp`) or the server's own cluster (`inCluster`) set `credential.kind` and `subject`: an EKS access entry's user or group, an AKS object id or a GKE service account email as a `User`, or for `inCluster` the user `system:serviceaccount:<namespace>:<name>` of the server's ServiceAccount.

## Values

| Value | Default | Meaning |
|---|---|---|
| `credential.kind` | `serviceAccountToken` | `serviceAccountToken`, `inCluster`, `aws`, `azure` or `gcp` |
| `createNamespace` | `true` | Render the Namespace `skopos-web` (`serviceAccountToken` only) |
| `groups` | `[]` | Required, at least one: groups the server may impersonate, with their prefix |
| `users` | `[]` | Users the server may impersonate, with their prefix; empty means any user |
| `subject.kind` | `""` | `User` or `Group`; required for every kind except `serviceAccountToken` |
| `subject.name` | `""` | Name of that user or group; required for every kind except `serviceAccountToken` |
