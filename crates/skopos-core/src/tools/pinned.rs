//! The managed downloads (F14). Each SHA-256 value was copied on 2026-11-09 from the
//! `.sha256` file published beside the download, at the URL in its comment. The extra
//! versions come from the same `.sha256` files, copied on 2026-12-04.

use super::ToolName;
use crate::helm::LooseVersion;

pub const HELM_VERSION: &str = "v4.3.1";
pub const KUBECTL_VERSION: &str = "v1.37.2";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    TarGz,
    Zip,
    /// The download is the binary itself.
    Bare,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedDownload {
    pub tool: ToolName,
    pub version: String,
    /// `linux`, `darwin` or `windows`.
    pub os: String,
    /// `amd64` or `arm64`.
    pub arch: String,
    pub url: String,
    /// Lowercase hex.
    pub sha256: String,
    pub format: ArchiveFormat,
    /// The archive entry that holds the binary. `None` for a bare download.
    pub entry: Option<String>,
}

const HELM_SHA256: [(&str, &str, &str); 6] = [
    // https://get.helm.sh/helm-v4.3.1-linux-amd64.tar.gz.sha256
    (
        "linux",
        "amd64",
        "0403a88ae20913d11b10a2467b50087721fea7581736da6b9d3992f5357fe54b",
    ),
    // https://get.helm.sh/helm-v4.3.1-linux-arm64.tar.gz.sha256
    (
        "linux",
        "arm64",
        "8cf8f66ecbc252ac8f7f06cca68aba88508ddfde3a6a34feb1678ad1694b4f88",
    ),
    // https://get.helm.sh/helm-v4.3.1-darwin-amd64.tar.gz.sha256
    (
        "darwin",
        "amd64",
        "34bec4eba761ba5c16d1965ee6b8f5b0abe5993974a802274e2a4f0418893d89",
    ),
    // https://get.helm.sh/helm-v4.3.1-darwin-arm64.tar.gz.sha256
    (
        "darwin",
        "arm64",
        "6b4e61c8cd27d99e5a801e63ff25dd5c70b36875c2cd659d3e9ce6b76fc23198",
    ),
    // https://get.helm.sh/helm-v4.3.1-windows-amd64.zip.sha256
    (
        "windows",
        "amd64",
        "fcfd7b796dcf0f225abc40b5636a3b01f55f3de2fb1dfb18475df94e62c14112",
    ),
    // https://get.helm.sh/helm-v4.3.1-windows-arm64.zip.sha256
    (
        "windows",
        "arm64",
        "373edaae86db70342ef39b014e2e7764ea8f9cff08714843daa5e55b5ee492f2",
    ),
];

const KUBECTL_SHA256: [(&str, &str, &str); 6] = [
    // https://dl.k8s.io/release/v1.37.2/bin/linux/amd64/kubectl.sha256
    (
        "linux",
        "amd64",
        "c04487523e7aa7d1493f7808174c899db93d7a9cf57531420cd76b9bd415f8f4",
    ),
    // https://dl.k8s.io/release/v1.37.2/bin/linux/arm64/kubectl.sha256
    (
        "linux",
        "arm64",
        "fcc16f63186659d9722014b7e02d5fdd2d4e669cb8c0ab66365d7d3b8ba03509",
    ),
    // https://dl.k8s.io/release/v1.37.2/bin/darwin/amd64/kubectl.sha256
    (
        "darwin",
        "amd64",
        "88379aff5c8111de6be0a394adffba2819e44cde269f3ab23cef76de1a48eaa8",
    ),
    // https://dl.k8s.io/release/v1.37.2/bin/darwin/arm64/kubectl.sha256
    (
        "darwin",
        "arm64",
        "55701af0d51815ee335f240e48acf0959c3c23017ed3fa816e880c4a92bae581",
    ),
    // https://dl.k8s.io/release/v1.37.2/bin/windows/amd64/kubectl.exe.sha256
    (
        "windows",
        "amd64",
        "1691938f7de0e931969f9968c3601cf32d6b0d573573afb4ce471f3d28f51984",
    ),
    // https://dl.k8s.io/release/v1.37.2/bin/windows/arm64/kubectl.exe.sha256
    (
        "windows",
        "arm64",
        "0f5965e47e4d864cf3409d8a744560b335a7c8244d0cab25e5bbba38738ef9ae",
    ),
];

fn helm_download(version: &str, os: &str, arch: &str, sha256: &str) -> PinnedDownload {
    let (extension, format, binary) = if os == "windows" {
        ("zip", ArchiveFormat::Zip, "helm.exe")
    } else {
        ("tar.gz", ArchiveFormat::TarGz, "helm")
    };
    PinnedDownload {
        tool: ToolName::Helm,
        version: version.to_owned(),
        os: os.to_owned(),
        arch: arch.to_owned(),
        url: format!("https://get.helm.sh/helm-{version}-{os}-{arch}.{extension}"),
        sha256: sha256.to_owned(),
        format,
        entry: Some(format!("{os}-{arch}/{binary}")),
    }
}

fn kubectl_download(version: &str, os: &str, arch: &str, sha256: &str) -> PinnedDownload {
    let binary = if os == "windows" {
        "kubectl.exe"
    } else {
        "kubectl"
    };
    PinnedDownload {
        tool: ToolName::Kubectl,
        version: version.to_owned(),
        os: os.to_owned(),
        arch: arch.to_owned(),
        url: format!("https://dl.k8s.io/release/{version}/bin/{os}/{arch}/{binary}"),
        sha256: sha256.to_owned(),
        format: ArchiveFormat::Bare,
        entry: None,
    }
}

/// Every pinned download, for every platform.
pub fn pinned_downloads() -> Vec<PinnedDownload> {
    let helm = HELM_SHA256
        .iter()
        .map(|&(os, arch, sha256)| helm_download(HELM_VERSION, os, arch, sha256));
    let kubectl = KUBECTL_SHA256
        .iter()
        .map(|&(os, arch, sha256)| kubectl_download(KUBECTL_VERSION, os, arch, sha256));
    helm.chain(kubectl).collect()
}

#[allow(clippy::type_complexity)]
pub(crate) const KUBECTL_EXTRA: &[(&str, &[(&str, &str, &str)])] = &[
    (
        "v1.36.7",
        &[
            // https://dl.k8s.io/release/v1.36.7/bin/linux/amd64/kubectl.sha256
            (
                "linux",
                "amd64",
                "b08f96b43904747897fe569b3c51056b00ddfc67847f6db1bf9fe0c9583a2d26",
            ),
            // https://dl.k8s.io/release/v1.36.7/bin/linux/arm64/kubectl.sha256
            (
                "linux",
                "arm64",
                "4e83edb4cc75beae9dc7cfb42be71899d5397a7b6a2384fbe1ae163d4f544aaf",
            ),
            // https://dl.k8s.io/release/v1.36.7/bin/darwin/amd64/kubectl.sha256
            (
                "darwin",
                "amd64",
                "ca582ece9c1156578698c903ea6c3da015da753b3206e1274cbaa2be86d1545b",
            ),
            // https://dl.k8s.io/release/v1.36.7/bin/darwin/arm64/kubectl.sha256
            (
                "darwin",
                "arm64",
                "a6d4cd1d1b3806b152595637d3925f9cf349ce40e1809298829aba7670f6d4e9",
            ),
            // https://dl.k8s.io/release/v1.36.7/bin/windows/amd64/kubectl.exe.sha256
            (
                "windows",
                "amd64",
                "68d9e76bca751214a5757a6903b24e490e448f6510fc8a47906b787c98823e0a",
            ),
            // https://dl.k8s.io/release/v1.36.7/bin/windows/arm64/kubectl.exe.sha256
            (
                "windows",
                "arm64",
                "fbc845c34172a15df5ccb97888534ed3c3348f081b51ef6f0ca005a415ee168c",
            ),
        ],
    ),
    (
        "v1.35.11",
        &[
            // https://dl.k8s.io/release/v1.35.11/bin/linux/amd64/kubectl.sha256
            (
                "linux",
                "amd64",
                "eeddea383a302f9a633a292af1d886054c7cf152fb407f827f12bfe286dc46d6",
            ),
            // https://dl.k8s.io/release/v1.35.11/bin/linux/arm64/kubectl.sha256
            (
                "linux",
                "arm64",
                "e69973a0b8c23412f2f6bba6a91b98579a1787c4d731fb4cb5987ba273763318",
            ),
            // https://dl.k8s.io/release/v1.35.11/bin/darwin/amd64/kubectl.sha256
            (
                "darwin",
                "amd64",
                "528798e1517180416df80b800ba520c3a33077d9fb7ce8999b75cebd4fc8fd01",
            ),
            // https://dl.k8s.io/release/v1.35.11/bin/darwin/arm64/kubectl.sha256
            (
                "darwin",
                "arm64",
                "2eb5ac1342e3f5e18b95536e40691940995a9923e72c031b763ff3acbd7107b9",
            ),
            // https://dl.k8s.io/release/v1.35.11/bin/windows/amd64/kubectl.exe.sha256
            (
                "windows",
                "amd64",
                "5716da856ab16cf7d14a3b3b05582d531e8a324c3f4a21f844fdeb8bfd80b77f",
            ),
            // https://dl.k8s.io/release/v1.35.11/bin/windows/arm64/kubectl.exe.sha256
            (
                "windows",
                "arm64",
                "dc5bdca6cab70e96964b9d3a528748a86adf37152aba29a68aa578da27d21e1b",
            ),
        ],
    ),
    (
        "v1.34.13",
        &[
            // https://dl.k8s.io/release/v1.34.13/bin/linux/amd64/kubectl.sha256
            (
                "linux",
                "amd64",
                "b4bb494e9466a7a94bb851414548bc0d3e2f8da90757e6eccc3371e648648591",
            ),
            // https://dl.k8s.io/release/v1.34.13/bin/linux/arm64/kubectl.sha256
            (
                "linux",
                "arm64",
                "66e8283d52d9bc1f9c0e9daade7c971cd20db5a379306862897dfb25395f3e03",
            ),
            // https://dl.k8s.io/release/v1.34.13/bin/darwin/amd64/kubectl.sha256
            (
                "darwin",
                "amd64",
                "7655b001c24adffac62f7905bde27ccdd2f59cc32bb947f72a8f6e984ca69cb1",
            ),
            // https://dl.k8s.io/release/v1.34.13/bin/darwin/arm64/kubectl.sha256
            (
                "darwin",
                "arm64",
                "c246beefae38db97fd82977864fe9253cd14a3f66325827e56082747bd72143d",
            ),
            // https://dl.k8s.io/release/v1.34.13/bin/windows/amd64/kubectl.exe.sha256
            (
                "windows",
                "amd64",
                "b92ac6e0ad545f224a043545e128922106b2ceb8265185b187978f62763bc525",
            ),
            // https://dl.k8s.io/release/v1.34.13/bin/windows/arm64/kubectl.exe.sha256
            (
                "windows",
                "arm64",
                "7e51264c093641a3dc09e68f1d59d80cb6ae0738fa5518ab2900e207734a1d65",
            ),
        ],
    ),
    (
        "v1.33.13",
        &[
            // https://dl.k8s.io/release/v1.33.13/bin/linux/amd64/kubectl.sha256
            (
                "linux",
                "amd64",
                "316d712726d857c20744c57cb36aa47cfc79bc0af7e82cebf3780244b654c073",
            ),
            // https://dl.k8s.io/release/v1.33.13/bin/linux/arm64/kubectl.sha256
            (
                "linux",
                "arm64",
                "9fe8aadd5aab9421978c7ac95de6fad304a3c4c0ce9dbf4127579779e0699080",
            ),
            // https://dl.k8s.io/release/v1.33.13/bin/darwin/amd64/kubectl.sha256
            (
                "darwin",
                "amd64",
                "5c55bdb8896681b6921cad3cff20a09b424887bb5bcb771de84b42e4322faeeb",
            ),
            // https://dl.k8s.io/release/v1.33.13/bin/darwin/arm64/kubectl.sha256
            (
                "darwin",
                "arm64",
                "17e3d0a6d9908914c67370b329b6aa9489de7ca035ecd5b7773456cdbe318bbd",
            ),
            // https://dl.k8s.io/release/v1.33.13/bin/windows/amd64/kubectl.exe.sha256
            (
                "windows",
                "amd64",
                "c31bd80c43b7784b461853c5c78d70b5e6ac57f612e17ead9f083aaf89ad763e",
            ),
            // https://dl.k8s.io/release/v1.33.13/bin/windows/arm64/kubectl.exe.sha256
            (
                "windows",
                "arm64",
                "1055b7b60f4fc16ce482fdd3ee8257867c87961522165b2d9a762a6adf1ddbfb",
            ),
        ],
    ),
    (
        "v1.32.13",
        &[
            // https://dl.k8s.io/release/v1.32.13/bin/linux/amd64/kubectl.sha256
            (
                "linux",
                "amd64",
                "db2ae479a63f3665d7f704ab18c0d4d4050144237980763221835b7305703c4c",
            ),
            // https://dl.k8s.io/release/v1.32.13/bin/linux/arm64/kubectl.sha256
            (
                "linux",
                "arm64",
                "b1f87f196633a89208546d79bfa4e2470bda70e7bf42c4d3adb008ec208da9d1",
            ),
            // https://dl.k8s.io/release/v1.32.13/bin/darwin/amd64/kubectl.sha256
            (
                "darwin",
                "amd64",
                "925e89bdf7e30d9a356625b3b368b93261300cdee6c053935eb50ed9e657e769",
            ),
            // https://dl.k8s.io/release/v1.32.13/bin/darwin/arm64/kubectl.sha256
            (
                "darwin",
                "arm64",
                "97c78912825a83e91c67fdae588a5a26dec53d58370210c78612dec04a71fc21",
            ),
            // https://dl.k8s.io/release/v1.32.13/bin/windows/amd64/kubectl.exe.sha256
            (
                "windows",
                "amd64",
                "3dbef017631b5052a2f2f17246295afd137925687f5bf9c4cb7ca90ff45e4b37",
            ),
            // https://dl.k8s.io/release/v1.32.13/bin/windows/arm64/kubectl.exe.sha256
            (
                "windows",
                "arm64",
                "5c8f41a41107d5f57da1b8bb1ffb0f4271509b4b504c0e73b771aa2c1a177760",
            ),
        ],
    ),
    (
        "v1.31.14",
        &[
            // https://dl.k8s.io/release/v1.31.14/bin/linux/amd64/kubectl.sha256
            (
                "linux",
                "amd64",
                "8791ec7c8966b61420d55103a5fb948de9f0ca3d7306d789734975ad9704bdb0",
            ),
            // https://dl.k8s.io/release/v1.31.14/bin/linux/arm64/kubectl.sha256
            (
                "linux",
                "arm64",
                "3abb0c2d7121e1833831f56fd857a93de386e76d14b64baf86220d0afe495209",
            ),
            // https://dl.k8s.io/release/v1.31.14/bin/darwin/amd64/kubectl.sha256
            (
                "darwin",
                "amd64",
                "efcaa4da4ff8d1a4d08e972f24c06ab99de2f16bd91c436fd602a275b73d3b78",
            ),
            // https://dl.k8s.io/release/v1.31.14/bin/darwin/arm64/kubectl.sha256
            (
                "darwin",
                "arm64",
                "ee72e65cc206edc9b0d878e6d896fa31683dc1ba4c04944984efa07eebfc4725",
            ),
            // https://dl.k8s.io/release/v1.31.14/bin/windows/amd64/kubectl.exe.sha256
            (
                "windows",
                "amd64",
                "f2cfd06892ada8e81ec5a491129ce4485a52effeb2778e308c4bca39017beaf1",
            ),
            // https://dl.k8s.io/release/v1.31.14/bin/windows/arm64/kubectl.exe.sha256
            (
                "windows",
                "arm64",
                "d6c68f1d18a775b49de5651cdf886cec6a2a2177cc4696250343fec6795dd4bf",
            ),
        ],
    ),
    (
        "v1.30.14",
        &[
            // https://dl.k8s.io/release/v1.30.14/bin/linux/amd64/kubectl.sha256
            (
                "linux",
                "amd64",
                "7ccac981ece0098284d8961973295f5124d78eab7b89ba5023f35591baa16271",
            ),
            // https://dl.k8s.io/release/v1.30.14/bin/linux/arm64/kubectl.sha256
            (
                "linux",
                "arm64",
                "a32e46ae15fe41292dc6a7cd76beba7104282a5a3fa9e3686319000a537f4f5d",
            ),
            // https://dl.k8s.io/release/v1.30.14/bin/darwin/amd64/kubectl.sha256
            (
                "darwin",
                "amd64",
                "9d9e5062fdba88b45f57d8fe322545d129cc5ef1e572f7f4f0c4b6579162b7da",
            ),
            // https://dl.k8s.io/release/v1.30.14/bin/darwin/arm64/kubectl.sha256
            (
                "darwin",
                "arm64",
                "af47a6a5f25630aa2bd68e56d21110b46aa1595a2d99f936637c75bc6bb65016",
            ),
            // https://dl.k8s.io/release/v1.30.14/bin/windows/amd64/kubectl.exe.sha256
            (
                "windows",
                "amd64",
                "6a62fce10ff4c18dc917d8e9d3ec506e74d46b9e0016722d417afb7f0d619290",
            ),
            // https://dl.k8s.io/release/v1.30.14/bin/windows/arm64/kubectl.exe.sha256
            (
                "windows",
                "arm64",
                "62d57a6f85e26d98cbb718740a177f466df237c6a365665c07130a103c524216",
            ),
        ],
    ),
    (
        "v1.29.15",
        &[
            // https://dl.k8s.io/release/v1.29.15/bin/linux/amd64/kubectl.sha256
            (
                "linux",
                "amd64",
                "3473e14c7b024a6e5403c6401b273b3faff8e5b1fed022d633815eb3168e4516",
            ),
            // https://dl.k8s.io/release/v1.29.15/bin/linux/arm64/kubectl.sha256
            (
                "linux",
                "arm64",
                "a41984dc0ff34ee05f1283ebd9b3121c003b3469b97214738246faa5b6788f7c",
            ),
            // https://dl.k8s.io/release/v1.29.15/bin/darwin/amd64/kubectl.sha256
            (
                "darwin",
                "amd64",
                "fe172c614d423b31d57dca699f1c3990042bfb90768512814d2614dce4563f15",
            ),
            // https://dl.k8s.io/release/v1.29.15/bin/darwin/arm64/kubectl.sha256
            (
                "darwin",
                "arm64",
                "1505a09992579bdc94565d872d840c97acfa84cc0478302491b58a754d4de5d6",
            ),
            // https://dl.k8s.io/release/v1.29.15/bin/windows/amd64/kubectl.exe.sha256
            (
                "windows",
                "amd64",
                "944b1961f0ad18019f4a29d6a046f3ec7e25149b839da6f74f14743e03853164",
            ),
            // https://dl.k8s.io/release/v1.29.15/bin/windows/arm64/kubectl.exe.sha256
            (
                "windows",
                "arm64",
                "bdb9a41a2832fda59abc7a203d7545094406375d65df5af10b86659600f9b46e",
            ),
        ],
    ),
    (
        "v1.28.15",
        &[
            // https://dl.k8s.io/release/v1.28.15/bin/linux/amd64/kubectl.sha256
            (
                "linux",
                "amd64",
                "1f7651ad0b50ef4561aa82e77f3ad06599b5e6b0b2a5fb6c4f474d95a77e41c5",
            ),
            // https://dl.k8s.io/release/v1.28.15/bin/linux/arm64/kubectl.sha256
            (
                "linux",
                "arm64",
                "7d45d9620e67095be41403ed80765fe47fcfbf4b4ed0bf0d1c8fe80345bda7d3",
            ),
            // https://dl.k8s.io/release/v1.28.15/bin/darwin/amd64/kubectl.sha256
            (
                "darwin",
                "amd64",
                "3180c84131002037d60fe7322794c20297d0e1b1514eaea20e33f77a00d8f2f4",
            ),
            // https://dl.k8s.io/release/v1.28.15/bin/darwin/arm64/kubectl.sha256
            (
                "darwin",
                "arm64",
                "06a276bdb6da95af148d589f6c983ec8ea10c38f277ced6d97123938c8146078",
            ),
            // https://dl.k8s.io/release/v1.28.15/bin/windows/amd64/kubectl.exe.sha256
            (
                "windows",
                "amd64",
                "a4c470b8c0a22d8a29e9076f1240b431fce0078f53a6c46a2681a6154d0ab3bc",
            ),
            // https://dl.k8s.io/release/v1.28.15/bin/windows/arm64/kubectl.exe.sha256
            (
                "windows",
                "arm64",
                "5ae55b1650dc875715f7fea4300e1d432a8e1fa60e42f69878d044a80b6cdc80",
            ),
        ],
    ),
    (
        "v1.27.16",
        &[
            // https://dl.k8s.io/release/v1.27.16/bin/linux/amd64/kubectl.sha256
            (
                "linux",
                "amd64",
                "97ea7cd771d0c6e3332614668a40d2c5996f0053ff11b44b198ea84dba0818cb",
            ),
            // https://dl.k8s.io/release/v1.27.16/bin/linux/arm64/kubectl.sha256
            (
                "linux",
                "arm64",
                "2f50cb29d73f696ffb57437d3e2c95b22c54f019de1dba19e2b834e0b4501eb9",
            ),
            // https://dl.k8s.io/release/v1.27.16/bin/darwin/amd64/kubectl.sha256
            (
                "darwin",
                "amd64",
                "8d7f339660ba9b33ed56d540bed41b37babc945975a9e7027010697249b9ac5a",
            ),
            // https://dl.k8s.io/release/v1.27.16/bin/darwin/arm64/kubectl.sha256
            (
                "darwin",
                "arm64",
                "d6bc47098bcb13a0ff5c267b30021b499aff4d960bd92610c2b0bc6f6e7246c9",
            ),
            // https://dl.k8s.io/release/v1.27.16/bin/windows/amd64/kubectl.exe.sha256
            (
                "windows",
                "amd64",
                "b196e81746f33bad442cd033f5e76fcec90c93c767cd060ebe3ab2f1fb97abc0",
            ),
            // https://dl.k8s.io/release/v1.27.16/bin/windows/arm64/kubectl.exe.sha256
            (
                "windows",
                "arm64",
                "63de8994b2a6b3c377c1c6216dd2caa3d202fd5115073c2b58373797de787c18",
            ),
        ],
    ),
];

#[allow(clippy::type_complexity)]
pub(crate) const HELM_EXTRA: &[(&str, &[(&str, &str, &str)])] = &[
    (
        "v3.22.1",
        &[
            // https://get.helm.sh/helm-v3.22.1-linux-amd64.tar.gz.sha256
            (
                "linux",
                "amd64",
                "896cf63684a42a723d61c980369d6e588330927deb13676ca0d85006dd6da0ea",
            ),
            // https://get.helm.sh/helm-v3.22.1-linux-arm64.tar.gz.sha256
            (
                "linux",
                "arm64",
                "4c29e286b279d170fa048ddfc3e4e83dcd069ca9c52102766ba672d7149e694d",
            ),
            // https://get.helm.sh/helm-v3.22.1-darwin-amd64.tar.gz.sha256
            (
                "darwin",
                "amd64",
                "cf850a81b908f8eef0331e6b18776da2767bcac639ca84472311dad20008495c",
            ),
            // https://get.helm.sh/helm-v3.22.1-darwin-arm64.tar.gz.sha256
            (
                "darwin",
                "arm64",
                "e73da8a0b0d5193774fdff17ce6319c7436bb22ee229b45fd64f3c40368c753a",
            ),
            // https://get.helm.sh/helm-v3.22.1-windows-amd64.zip.sha256
            (
                "windows",
                "amd64",
                "32ce9f4509b81782c9740898c43946e1f97c4d93ec5d10222c9b6eeec21ea043",
            ),
            // https://get.helm.sh/helm-v3.22.1-windows-arm64.zip.sha256
            (
                "windows",
                "arm64",
                "10104b049309d4c751bca88254843e16edd84141411f63503f10845ea33cbd2f",
            ),
        ],
    ),
    (
        "v3.18.6",
        &[
            // https://get.helm.sh/helm-v3.18.6-linux-amd64.tar.gz.sha256
            (
                "linux",
                "amd64",
                "3f43c0aa57243852dd542493a0f54f1396c0bc8ec7296bbb2c01e802010819ce",
            ),
            // https://get.helm.sh/helm-v3.18.6-linux-arm64.tar.gz.sha256
            (
                "linux",
                "arm64",
                "5b8e00b6709caab466cbbb0bc29ee09059b8dc9417991dd04b497530e49b1737",
            ),
            // https://get.helm.sh/helm-v3.18.6-darwin-amd64.tar.gz.sha256
            (
                "darwin",
                "amd64",
                "80cad0470e38cf25731cdead7c32dfbeb887bc177bd6fa01e31b065722f8f06b",
            ),
            // https://get.helm.sh/helm-v3.18.6-darwin-arm64.tar.gz.sha256
            (
                "darwin",
                "arm64",
                "48e30d236a1f334c6acb78501be5a851eaa2a267fefeb1131b6484eb2f9f30d7",
            ),
            // https://get.helm.sh/helm-v3.18.6-windows-amd64.zip.sha256
            (
                "windows",
                "amd64",
                "4263320a8d70df0bb1e245534fba1b541f9889005cdb68dec9798b197c3f66b0",
            ),
            // https://get.helm.sh/helm-v3.18.6-windows-arm64.zip.sha256
            (
                "windows",
                "arm64",
                "fdff469f270d8a155d9289843b92f7b00b2ca353b8ec61532e920eeb3fc2b480",
            ),
        ],
    ),
    (
        "v3.15.4",
        &[
            // https://get.helm.sh/helm-v3.15.4-linux-amd64.tar.gz.sha256
            (
                "linux",
                "amd64",
                "11400fecfc07fd6f034863e4e0c4c4445594673fd2a129e701fe41f31170cfa9",
            ),
            // https://get.helm.sh/helm-v3.15.4-linux-arm64.tar.gz.sha256
            (
                "linux",
                "arm64",
                "fa419ecb139442e8a594c242343fafb7a46af3af34041c4eac1efcc49d74e626",
            ),
            // https://get.helm.sh/helm-v3.15.4-darwin-amd64.tar.gz.sha256
            (
                "darwin",
                "amd64",
                "1bc3f354f7ce4d7fd9cfa5bcc701c1f32c88d27076d96c2792d5b5226062aee5",
            ),
            // https://get.helm.sh/helm-v3.15.4-darwin-arm64.tar.gz.sha256
            (
                "darwin",
                "arm64",
                "88115846a1fb58f8eb8f64fec5c343d95ca394f1be811602fa54a887c98730ac",
            ),
            // https://get.helm.sh/helm-v3.15.4-windows-amd64.zip.sha256
            (
                "windows",
                "amd64",
                "023b96f02e812cda1a1d5c950cb321834a56f4a50ca90146ff447a81be0ae5b6",
            ),
        ],
    ),
];

/// The versions a cluster may choose besides the main ones (cluster tools spec §5.3).
pub fn extra_downloads() -> Vec<PinnedDownload> {
    let helm = HELM_EXTRA.iter().flat_map(|&(version, entries)| {
        entries
            .iter()
            .map(move |&(os, arch, sha256)| helm_download(version, os, arch, sha256))
    });
    let kubectl = KUBECTL_EXTRA.iter().flat_map(|&(version, entries)| {
        entries
            .iter()
            .map(move |&(os, arch, sha256)| kubectl_download(version, os, arch, sha256))
    });
    helm.chain(kubectl).collect()
}

/// The newest Kubernetes minor each pinned helm minor was compiled against, from the helm
/// version skew tables (https://helm.sh/docs/topics/version_skew/ and
/// https://helm.sh/docs/v3/topics/version_skew): helm supports it and the three before it.
const HELM_KUBE_MAX: &[((u64, u64), u32)] =
    &[((4, 3), 37), ((3, 22), 37), ((3, 18), 33), ((3, 15), 30)];

/// The oldest and newest Kubernetes minor (`1.<n>`) a version supports. kubectl: one minor
/// older or newer (Kubernetes version skew policy). helm: `HELM_KUBE_MAX` and the three
/// before it. `None` when the version is not one of these.
pub fn supported_minors(tool: ToolName, version: &str) -> Option<(u32, u32)> {
    let [major, minor, _] = LooseVersion::parse(version)?.numbers;
    match tool {
        ToolName::Kubectl if major == 1 => {
            let minor = u32::try_from(minor).ok()?;
            Some((minor.saturating_sub(1), minor.checked_add(1)?))
        }
        ToolName::Kubectl => None,
        ToolName::Helm => HELM_KUBE_MAX
            .iter()
            .find(|(key, _)| *key == (major, minor))
            .map(|&(_, max)| (max - 3, max)),
    }
}

/// A cluster's minor from its `/version` `gitVersion`, vendor suffixes included
/// (`v1.29.4-eks-…`, `v1.30.2+k3s1`). `None` unless it is `1.<n>`.
pub fn cluster_minor(version: &str) -> Option<u32> {
    let [major, minor, _] = LooseVersion::parse(version)?.numbers;
    if major != 1 {
        return None;
    }
    u32::try_from(minor).ok()
}

/// This build's OS and architecture in the names the downloads use, if it has downloads.
pub fn current_platform() -> Option<(&'static str, &'static str)> {
    let os = match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "darwin",
        "windows" => "windows",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => return None,
    };
    Some((os, arch))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn find(tool: ToolName, os: &str, arch: &str) -> PinnedDownload {
        pinned_downloads()
            .into_iter()
            .find(|entry| entry.tool == tool && entry.os == os && entry.arch == arch)
            .unwrap()
    }

    #[test]
    fn one_download_per_tool_os_and_architecture() {
        let all = pinned_downloads();
        assert_eq!(all.len(), 12);
        let mut seen = HashSet::new();
        for entry in &all {
            assert!(
                seen.insert((entry.tool, entry.os.clone(), entry.arch.clone())),
                "{entry:?}"
            );
            assert!(entry.url.starts_with("https://"), "{entry:?}");
            assert_eq!(entry.sha256.len(), 64, "{entry:?}");
            assert!(entry
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        }
        for tool in ToolName::ALL {
            for os in ["linux", "darwin", "windows"] {
                for arch in ["amd64", "arm64"] {
                    assert!(
                        seen.contains(&(tool, os.to_owned(), arch.to_owned())),
                        "{tool:?} {os} {arch}"
                    );
                }
            }
        }
    }

    #[test]
    fn urls_and_entries_follow_the_official_layout() {
        let helm = find(ToolName::Helm, "linux", "amd64");
        assert_eq!(
            helm.url,
            "https://get.helm.sh/helm-v4.3.1-linux-amd64.tar.gz"
        );
        assert_eq!(helm.format, ArchiveFormat::TarGz);
        assert_eq!(helm.entry.as_deref(), Some("linux-amd64/helm"));
        assert_eq!(
            helm.sha256,
            "0403a88ae20913d11b10a2467b50087721fea7581736da6b9d3992f5357fe54b"
        );

        let helm = find(ToolName::Helm, "windows", "arm64");
        assert_eq!(
            helm.url,
            "https://get.helm.sh/helm-v4.3.1-windows-arm64.zip"
        );
        assert_eq!(helm.format, ArchiveFormat::Zip);
        assert_eq!(helm.entry.as_deref(), Some("windows-arm64/helm.exe"));

        let kubectl = find(ToolName::Kubectl, "darwin", "arm64");
        assert_eq!(
            kubectl.url,
            "https://dl.k8s.io/release/v1.37.2/bin/darwin/arm64/kubectl"
        );
        assert_eq!((kubectl.format, kubectl.entry), (ArchiveFormat::Bare, None));
        assert_eq!(
            kubectl.sha256,
            "55701af0d51815ee335f240e48acf0959c3c23017ed3fa816e880c4a92bae581"
        );

        let kubectl = find(ToolName::Kubectl, "windows", "amd64");
        assert_eq!(
            kubectl.url,
            "https://dl.k8s.io/release/v1.37.2/bin/windows/amd64/kubectl.exe"
        );
    }

    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn this_platform_has_downloads() {
        let (os, arch) = current_platform().unwrap();
        assert!(pinned_downloads()
            .iter()
            .any(|entry| entry.os == os && entry.arch == arch));
    }

    #[test]
    fn extra_versions_are_complete_and_well_formed() {
        let extras = extra_downloads();
        let kubectl: Vec<_> = extras
            .iter()
            .filter(|e| e.tool == ToolName::Kubectl)
            .collect();
        let helm: Vec<_> = extras.iter().filter(|e| e.tool == ToolName::Helm).collect();
        assert_eq!((kubectl.len(), helm.len()), (60, 17));
        let mut seen = HashSet::new();
        for entry in &extras {
            assert!(
                seen.insert((
                    entry.tool,
                    entry.version.clone(),
                    entry.os.clone(),
                    entry.arch.clone()
                )),
                "{entry:?}"
            );
            assert!(entry.url.starts_with("https://"), "{entry:?}");
            assert_eq!(entry.sha256.len(), 64, "{entry:?}");
            assert!(entry
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
            assert_ne!(entry.version, HELM_VERSION);
            assert_ne!(entry.version, KUBECTL_VERSION);
        }
        let minors: HashSet<u32> = kubectl
            .iter()
            .filter_map(|e| cluster_minor(&e.version))
            .collect();
        assert_eq!(minors, (27..=36).collect::<HashSet<u32>>());
        let helm_versions: HashSet<&str> = helm.iter().map(|e| e.version.as_str()).collect();
        assert_eq!(
            helm_versions,
            HashSet::from(["v3.15.4", "v3.18.6", "v3.22.1"])
        );
        assert!(!helm
            .iter()
            .any(|e| e.version == "v3.15.4" && e.os == "windows" && e.arch == "arm64"));
    }

    #[test]
    fn extra_urls_follow_the_official_layout() {
        let extras = extra_downloads();
        let find = |tool: ToolName, version: &str, os: &str, arch: &str| {
            extras
                .iter()
                .find(|e| e.tool == tool && e.version == version && e.os == os && e.arch == arch)
                .cloned()
                .unwrap()
        };
        let kubectl = find(ToolName::Kubectl, "v1.29.15", "windows", "amd64");
        assert_eq!(
            kubectl.url,
            "https://dl.k8s.io/release/v1.29.15/bin/windows/amd64/kubectl.exe"
        );
        assert_eq!((kubectl.format, kubectl.entry), (ArchiveFormat::Bare, None));
        let helm = find(ToolName::Helm, "v3.18.6", "darwin", "arm64");
        assert_eq!(
            helm.url,
            "https://get.helm.sh/helm-v3.18.6-darwin-arm64.tar.gz"
        );
        assert_eq!(helm.entry.as_deref(), Some("darwin-arm64/helm"));
        assert_eq!(
            helm.sha256,
            "48e30d236a1f334c6acb78501be5a851eaa2a267fefeb1131b6484eb2f9f30d7"
        );
    }

    #[test]
    fn supported_minors_follow_the_skew_policies() {
        assert_eq!(
            supported_minors(ToolName::Kubectl, "v1.37.2"),
            Some((36, 38))
        );
        assert_eq!(
            supported_minors(ToolName::Kubectl, "v1.27.16"),
            Some((26, 28))
        );
        assert_eq!(supported_minors(ToolName::Helm, "v4.3.1"), Some((34, 37)));
        assert_eq!(supported_minors(ToolName::Helm, "v3.22.1"), Some((34, 37)));
        assert_eq!(supported_minors(ToolName::Helm, "v3.18.6"), Some((30, 33)));
        assert_eq!(supported_minors(ToolName::Helm, "v3.15.4"), Some((27, 30)));
        assert_eq!(supported_minors(ToolName::Helm, "v3.13.0"), None);
        assert_eq!(supported_minors(ToolName::Kubectl, "v9.9.9"), None);
        assert_eq!(supported_minors(ToolName::Kubectl, "not a version"), None);
    }

    #[test]
    fn cluster_minor_reads_vendor_versions() {
        assert_eq!(cluster_minor("v1.29.4-eks-1234abc"), Some(29));
        assert_eq!(cluster_minor("v1.30.2+k3s1"), Some(30));
        assert_eq!(cluster_minor("v1.31.1-gke.1200"), Some(31));
        assert_eq!(cluster_minor("1.32.0"), Some(32));
        assert_eq!(cluster_minor("v2.0.0"), None);
        assert_eq!(cluster_minor("unknown"), None);
    }
}
