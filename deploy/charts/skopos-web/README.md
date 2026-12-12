# skopos-web

Installs the SkoposIDE web edition server: a StatefulSet (two replicas by default), a Service and a headless Service for the replicas, a ConfigMap with the server's configuration file, a Secret with the OIDC client secret and the cookie key, a ServiceAccount with a Role for Secrets, ConfigMaps and EndpointSlices of its own namespace, a NetworkPolicy and a PodDisruptionBudget. An Ingress or an HTTPRoute is optional. Each `clusters` entry becomes one registry Secret.

The target clusters need the `skopos-web-target` chart. Needs Kubernetes 1.21 or later and an OIDC provider with a client for the server.

```sh
helm install skopos-web oci://ghcr.io/tinyorbitvn/charts/skopos-web --namespace skopos --create-namespace \
  --set config.publicUrl=https://skopos.example.com \
  --set config.oidc.issuerUrl=https://keycloak.example.com/realms/main \
  --set config.oidc.clientId=skopos-web \
  --set oidcClientSecret=<client secret>
```

The NetworkPolicy admits only the chart's own pods. With `ingress.enabled` or `httpRoute.enabled`, add `--set networkPolicy.ingressFrom={ingress-nginx}` (the namespace of your ingress controller or gateway), or the site times out.

## Secrets

- `oidc-client-secret` and `cookie-key` live in the Secret `<fullname>-secrets`, mounted at `/etc/skopos/secrets/`.
- `cookie-key` is 64 hexadecimal characters. When `cookieKey` is empty, the chart generates one on the first install and keeps it on `helm upgrade` by reading the Secret in the cluster. Tools that render with `helm template` and apply the result (some GitOps setups) cannot read the cluster, so they get a new key on every render and sign everyone out. In that case set `cookieKey` or make the Secret yourself and set `existingSecret`.
- `existingSecret` names a Secret you made with the keys `oidc-client-secret` and `cookie-key`. The chart then renders no Secret of its own.
- A `serviceAccountToken` registry entry carries the token an administrator supplies under `token`. The server keeps the tokens it renews under its own key, `renewed-token`, which this chart never renders, so `helm upgrade` leaves a renewal alone. Put a new `token` in the values when the server was down for longer than the token's life.

## Registry entries (`clusters`)

One Secret `skopos-cluster-<name>` per entry, labelled `skopos-ide.app/kind: cluster`, with `config.yaml` and, for `serviceAccountToken`, `ca.crt` and `token`.

- `serviceAccountToken` needs `server`, `ca` and `token`.
- `aws` needs `credential.region` and `credential.clusterName`; `roleArn` is optional.
- `azure` needs `credential.subscriptionId`, `credential.resourceGroup` and `credential.clusterName`; `tenantId` and `serverAppId` are optional.
- `gcp` needs `credential.project`, `credential.location` and `credential.clusterName`.
- `inCluster` needs nothing.
- An entry of any kind except `serviceAccountToken` cannot set `server`, `ca` or `token`: the render fails and names the entry. The server reads the endpoint and the CA from the cloud, so a credential is only sent to the server it was made for.

## Values

| Value | Default | Meaning |
|---|---|---|
| `nameOverride` | `""` | Replaces the chart name in object names |
| `fullnameOverride` | `""` | Replaces the whole `<fullname>` |
| `replicaCount` | `2` | Replicas of the StatefulSet |
| `image.repository` | `ghcr.io/tinyorbitvn/skopos-web` | Image repository |
| `image.tag` | `""` | Image tag; empty means the chart's appVersion |
| `image.pullPolicy` | `IfNotPresent` | `Always`, `IfNotPresent` or `Never` |
| `imagePullSecrets` | `[]` | List of `{name: <secret>}` for a private registry |
| `config.listen` | `0.0.0.0:8080` | Listen address; the port is fixed at 8080 (`[::]:8080` is the other choice) |
| `config.publicUrl` | `""` | Required. The address people open |
| `config.uiDir` | `/usr/share/skopos/ui` | Folder of the web UI inside the image |
| `config.oidc.issuerUrl` | `""` | Required. The OIDC issuer |
| `config.oidc.clientId` | `""` | Required. The OIDC client id |
| `config.oidc.clientSecretFile` | `/etc/skopos/secrets/oidc-client-secret` | Fixed: where the chart mounts the secret |
| `config.oidc.scopes` | `[openid, profile, email]` | Scopes requested |
| `config.oidc.usernameClaim` | `preferred_username` | Claim that holds the user name |
| `config.oidc.usernamePrefix` | `oidc:` | Prefix of the user name on target clusters |
| `config.oidc.groupsClaim` | `groups` | Claim that holds the groups |
| `config.oidc.groupsPrefix` | `oidc:` | Prefix of the groups on target clusters |
| `config.access.signInGroups` | `[]` | Groups allowed to sign in; empty means everyone the provider lets in |
| `config.access.adminGroups` | `[]` | Groups with the admin screens |
| `config.session.cookieKeyFile` | `/etc/skopos/secrets/cookie-key` | Fixed: where the chart mounts the key |
| `config.session.idleMinutes` | `30` | Sign out after this many idle minutes |
| `config.session.maxHours` | `10` | Longest session |
| `config.features.nodeShell` | `true` | Node shells allowed |
| `config.features.secretValues` | `true` | Secret values shown |
| `config.features.serviceAccountKubeconfig` | `false` | ServiceAccount kubeconfigs allowed |
| `config.credentials.tokenLifetimeHours` | `24` | Lifetime of renewed ServiceAccount tokens |
| `config.limits.clustersPerUser` | `10` | Clusters one person can open |
| `config.limits.subscriptionsPerUser` | `200` | Live subscriptions per person |
| `config.limits.sessionsPerUser` | `10` | Sign-in sessions per person |
| `oidcClientSecret` | `""` | The OIDC client secret; required unless `existingSecret` is set |
| `cookieKey` | `""` | 64 hexadecimal characters; empty means generated and kept |
| `existingSecret` | `""` | Name of a Secret you made; the chart renders none |
| `serviceAccount.annotations` | `{}` | Annotations on the ServiceAccount (IAM role, workload identity) |
| `podAnnotations` | `{}` | Annotations on the pods |
| `podLabels` | `{}` | Labels on the pods |
| `resources` | `{}` | Container resources |
| `nodeSelector` | `{}` | Pod node selector |
| `tolerations` | `[]` | Pod tolerations |
| `affinity` | `{}` | Pod affinity |
| `ingress.enabled` | `false` | Render an Ingress |
| `ingress.className` | `""` | IngressClass name |
| `ingress.annotations` | `{}` | Ingress annotations |
| `ingress.host` | `""` | Required when enabled |
| `ingress.tls` | `[]` | List of `{hosts: [...], secretName: ...}` |
| `httpRoute.enabled` | `false` | Render an HTTPRoute (Gateway API `v1`) |
| `httpRoute.annotations` | `{}` | HTTPRoute annotations |
| `httpRoute.hostnames` | `[]` | Hostnames of the route |
| `httpRoute.parentRefs` | `[]` | Required when enabled: gateways, as `{name, namespace, sectionName}` |
| `networkPolicy.enabled` | `true` | Render the NetworkPolicy |
| `networkPolicy.ingressFrom` | `[]` | Namespaces whose pods may reach port 8080; the chart's own pods always may |
| `clusters` | `[]` | Registry entries, see above |
