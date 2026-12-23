export type ProductId = string;
export type InstanceId = string;

export type Product = {
  id: ProductId;
  name: string;
  summary: string;
  provider: string;
};

export type InstanceStatus = "not_installed" | "deploying" | "running" | "error";

export type AppInstance = {
  id: InstanceId;
  productId: ProductId;
  name: string;
  status: InstanceStatus;
  appUrl: string | null;
  apiUrl: string | null;
  message: string;
};

export type CatalogView = {
  products: Product[];
  instances: AppInstance[];
};

export type Route =
  | { name: "home" }
  | { name: "setup"; instanceId: InstanceId }
  | { name: "workspace"; instanceId?: InstanceId };

export const FOURSS_PRODUCT_ID = "fourss";
export const FOURSS_INSTANCE_ID = "fourss-default";
export const TICKET_RUNNER_PRODUCT_ID = "ticket-runner";
export const TICKET_RUNNER_INSTANCE_ID = "ticket-runner-default";

/** An app added from a project's buho folder. */
export type AddedApp = { id: string; name: string; summary: string; problem: string; waiting: boolean; running: boolean };

export type AppPreview = {
  id: string;
  name: string;
  summary: string;
  digest: string;
  files: string[];
  steps: string[];
  secrets: string[];
  memoryMb: number;
  ports: number[];
};

const ADDED = "added:";

export function addedInstanceId(appId: string): InstanceId {
  return ADDED + appId;
}

/** The app's id, or null for one of Buho's own apps. */
export function addedAppId(instanceId: InstanceId): string | null {
  return instanceId.startsWith(ADDED) ? instanceId.slice(ADDED.length) : null;
}
