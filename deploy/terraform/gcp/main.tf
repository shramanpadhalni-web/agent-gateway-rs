# GCP: private GKE Autopilot, Vertex AI reached through a Private Service
# Connect endpoint for Google APIs (the restricted VIP), the gateway's pod
# mapped to a Google service account with Vertex AI User, and an optional VPC
# Service Controls perimeter that blocks public access to the AI APIs.
#
# Reference, not a landing zone. Validate with `terraform init && terraform plan`.

terraform {
  required_version = ">= 1.6"
  required_providers {
    google = { source = "hashicorp/google", version = "~> 6.0" }
  }
}

provider "google" {
  project = var.project_id
  region  = var.region
}

resource "google_compute_network" "vpc" {
  name                    = "${var.name}-vpc"
  auto_create_subnetworks = false
}

resource "google_compute_subnetwork" "gke" {
  name                     = "${var.name}-gke"
  network                  = google_compute_network.vpc.id
  region                   = var.region
  ip_cidr_range            = "10.40.0.0/20"
  private_ip_google_access = true

  log_config {
    aggregation_interval = "INTERVAL_5_SEC"
    flow_sampling        = 0.5
    metadata             = "INCLUDE_ALL_METADATA"
  }

  secondary_ip_range {
    range_name    = "pods"
    ip_cidr_range = "10.44.0.0/14"
  }
  secondary_ip_range {
    range_name    = "services"
    ip_cidr_range = "10.48.0.0/20"
  }
}

resource "google_container_cluster" "gke" {
  name                = var.name
  location            = var.region
  network             = google_compute_network.vpc.id
  subnetwork          = google_compute_subnetwork.gke.id
  enable_autopilot    = true
  deletion_protection = var.environment == "prod"
  resource_labels     = { app = "agent-gateway", env = var.environment }

  release_channel {
    channel = "REGULAR"
  }

  # Only images whose signatures the project policy accepts may run: the
  # release workflow signs every image it pushes.
  binary_authorization {
    evaluation_mode = "PROJECT_SINGLETON_POLICY_ENFORCE"
  }

  master_auth {
    client_certificate_config {
      issue_client_certificate = false
    }
  }

  ip_allocation_policy {
    cluster_secondary_range_name  = "pods"
    services_secondary_range_name = "services"
  }

  private_cluster_config {
    enable_private_nodes    = true
    enable_private_endpoint = true
    master_ipv4_cidr_block  = "172.16.0.0/28"
  }

  master_authorized_networks_config {
    cidr_blocks {
      cidr_block   = "10.40.0.0/20"
      display_name = "in-vpc"
    }
  }
}

resource "google_compute_firewall" "deny_ingress" {
  name      = "${var.name}-deny-ingress"
  network   = google_compute_network.vpc.id
  direction = "INGRESS"
  priority  = 65534

  deny {
    protocol = "all"
  }
  source_ranges = ["0.0.0.0/0"]
}

# --- Private Service Connect endpoint for Google APIs ------------------------

resource "google_compute_global_address" "psc" {
  name         = "${var.name}-psc"
  purpose      = "PRIVATE_SERVICE_CONNECT"
  address_type = "INTERNAL"
  network      = google_compute_network.vpc.id
  address      = var.psc_ip
}

resource "google_compute_global_forwarding_rule" "psc" {
  name                  = "${replace(var.name, "-", "")}psc" # letters and digits only
  target                = "vpc-sc"                           # restricted VIP: only VPC-SC-supported APIs
  network               = google_compute_network.vpc.id
  ip_address            = google_compute_global_address.psc.id
  load_balancing_scheme = ""
}

resource "google_dns_managed_zone" "googleapis" {
  name       = "${var.name}-googleapis"
  dns_name   = "googleapis.com."
  visibility = "private"

  private_visibility_config {
    networks {
      network_url = google_compute_network.vpc.id
    }
  }
}

resource "google_dns_record_set" "googleapis_wildcard" {
  managed_zone = google_dns_managed_zone.googleapis.name
  name         = "*.googleapis.com."
  type         = "A"
  ttl          = 300
  rrdatas      = [var.psc_ip]
}

# --- Identity: Kubernetes service account -> Google service account ---------

resource "google_service_account" "gateway" {
  account_id   = "${var.name}-gw"
  display_name = "agent-gateway"
}

resource "google_project_iam_member" "gateway_vertex" {
  project = var.project_id
  role    = "roles/aiplatform.user"
  member  = "serviceAccount:${google_service_account.gateway.email}"
}

resource "google_service_account_iam_member" "gateway_wi" {
  service_account_id = google_service_account.gateway.name
  role               = "roles/iam.workloadIdentityUser"
  member             = "serviceAccount:${var.project_id}.svc.id.goog[${var.namespace}/agent-gateway]"
}

# --- Optional: VPC Service Controls perimeter (needs an org access policy) ---

resource "google_access_context_manager_service_perimeter" "ai" {
  count  = var.access_policy_id == "" ? 0 : 1
  parent = "accessPolicies/${var.access_policy_id}"
  name   = "accessPolicies/${var.access_policy_id}/servicePerimeters/${replace(var.name, "-", "_")}_ai"
  title  = "${var.name}-ai"

  status {
    resources           = ["projects/${var.project_number}"]
    restricted_services = ["aiplatform.googleapis.com"]
  }
}
