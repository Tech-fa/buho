export type Deployment = {
  hasDigitalOceanToken: boolean;
  hasResendApiKey: boolean;
  region: string;
  size: string;
  dropletId: number;
  dropletName: string;
  publicIp: string;
  fromEmail: string;
  adminEmail: string;
  adminPassword: string;
  status: string;
  running: boolean;
  appUrl: string;
  apiVersion: string;
  uiVersion: string;
  domain: string;
  appHost: string;
  apiHost: string;
  httpsReady: boolean;
  host: "digitalocean" | "server";
  sshUser: string;
  hasSshKey: boolean;
  installed: boolean;
};

export type ReleaseVersions = {
  apiVersion: string;
  uiVersion: string;
};

export type AppUpdate = {
  currentVersion: string;
  latestVersion: string;
  updateAvailable: boolean;
  downloadUrl: string;
};

export type RegionChoice = {
  slug: string;
  name: string;
};

export const TOKEN_URL = "https://cloud.digitalocean.com/account/api/tokens";
export const RESEND_URL = "https://resend.com/api-keys";
export const DROPLET_SIZE = "s-2vcpu-4gb";
