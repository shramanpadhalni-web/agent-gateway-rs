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
  default = "eu-central-1"
}

variable "vpc_cidr" {
  type    = string
  default = "10.20.0.0/16"
}

variable "kubernetes_version" {
  type    = string
  default = "1.33"
}

variable "namespace" {
  type    = string
  default = "ai-gateway"
}

variable "kms_key_arn" {
  description = "Customer-managed KMS key for the secret; null uses the AWS-managed key"
  type        = string
  default     = null
}
