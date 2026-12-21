variable "project_id" {
  type = string
}

variable "project_number" {
  description = "Needed only for the VPC Service Controls perimeter"
  type        = string
  default     = ""
}

variable "access_policy_id" {
  description = "Organisation access policy id; empty skips the perimeter"
  type        = string
  default     = ""
}

variable "name" {
  type    = string
  default = "agent-gateway"
}

variable "environment" {
  type    = string
  default = "dev"
}

variable "region" {
  type    = string
  default = "europe-west3"
}

variable "namespace" {
  type    = string
  default = "ai-gateway"
}

variable "psc_ip" {
  description = "Internal IP for the Private Service Connect endpoint (outside all subnets)"
  type        = string
  default     = "10.10.10.3"
}
