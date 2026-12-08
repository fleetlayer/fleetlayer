// The files that let fleetlayer.ai/connect open the phone app (sc-11018), written at build from repository variables so
// the IDs stay out of the repository: apple-app-site-association when APPLE_TEAM_ID is set, assetlinks.json when
// ANDROID_CERT_SHA256 is. Without them neither file exists, and the QR code's link opens the /connect page instead.
import type { APIRoute, GetStaticPaths } from "astro";
import { files } from "../../../scripts/link-files.mjs";

export const getStaticPaths: GetStaticPaths = () =>
  Object.entries(files(process.env)).map(([file, body]) => ({ params: { file }, props: { body } }));

export const GET: APIRoute = ({ props }) =>
  new Response(JSON.stringify(props.body), { headers: { "Content-Type": "application/json" } });
