// The phone app's link files for fleetlayer.ai (sc-11018): see src/pages/.well-known/[file].ts.

const BUNDLE = "ai.fleetlayer.app";

/** The link files for these environment variables, by name. */
export function files(env) {
  const out = {};
  const team = env.APPLE_TEAM_ID?.trim();
  if (team && /^[A-Z0-9]{10}$/.test(team)) {
    out["apple-app-site-association"] = {
      applinks: {
        details: [{ appIDs: [`${team}.${BUNDLE}`], components: [{ "/": "/connect" }, { "/": "/connect/" }] }],
      },
    };
  }
  const cert = env.ANDROID_CERT_SHA256?.trim();
  if (cert && /^([0-9A-F]{2}:){31}[0-9A-F]{2}$/i.test(cert)) {
    out["assetlinks.json"] = [
      {
        relation: ["delegate_permission/common.handle_all_urls"],
        target: { namespace: "android_app", package_name: BUNDLE, sha256_cert_fingerprints: [cert.toUpperCase()] },
      },
    ];
  }
  return out;
}

