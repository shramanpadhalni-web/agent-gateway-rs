# AWS: EKS in private subnets, Amazon Bedrock reached only through an
# interface VPC endpoint (PrivateLink), the gateway's pod given Bedrock access
# through EKS Pod Identity. No NAT route is needed for model traffic.
#
# Reference, not a landing zone: bring your own state backend, org guardrails
# and logging account. Validate with `terraform init && terraform plan`.

terraform {
  required_version = ">= 1.6"
  required_providers {
    aws = { source = "hashicorp/aws", version = "~> 5.70" }
  }
}

provider "aws" {
  region = var.region
}

data "aws_availability_zones" "available" {
  state = "available"
}

locals {
  azs = slice(data.aws_availability_zones.available.names, 0, 3)
}

module "vpc" {
  source  = "terraform-aws-modules/vpc/aws"
  version = "~> 5.0"

  name            = "${var.name}-vpc"
  cidr            = var.vpc_cidr
  azs             = local.azs
  private_subnets = [for i, _ in local.azs : cidrsubnet(var.vpc_cidr, 4, i)]
  public_subnets  = [for i, _ in local.azs : cidrsubnet(var.vpc_cidr, 8, 48 + i)]

  enable_nat_gateway   = true # for image pulls and OS updates, not for model calls
  single_nat_gateway   = var.environment != "prod"
  enable_dns_hostnames = true
  enable_dns_support   = true
}

module "eks" {
  source  = "terraform-aws-modules/eks/aws"
  version = "~> 20.0"

  cluster_name                             = var.name
  cluster_version                          = var.kubernetes_version
  vpc_id                                   = module.vpc.vpc_id
  subnet_ids                               = module.vpc.private_subnets
  cluster_endpoint_public_access           = false
  cluster_endpoint_private_access          = true
  enable_cluster_creator_admin_permissions = true

  cluster_addons = {
    eks-pod-identity-agent = {}
    vpc-cni                = {}
    coredns                = {}
    kube-proxy             = {}
  }

  eks_managed_node_groups = {
    gateway = {
      instance_types = ["m7g.large"] # Graviton: the image is built for arm64 too
      ami_type       = "AL2023_ARM_64_STANDARD"
      min_size       = 3
      max_size       = 12
      desired_size   = 3
    }
  }
}

# --- Private path to Bedrock and Secrets Manager -----------------------------
#
# The gateway calls Bedrock's OpenAI-compatible API:
#   https://bedrock-runtime.<region>.amazonaws.com/openai/v1/chat/completions
# with a Bedrock API key held in Secrets Manager. Private DNS on the interface
# endpoints means that hostname resolves to private IPs inside the VPC.

resource "aws_security_group" "endpoints" {
  name_prefix = "${var.name}-endpoints-"
  vpc_id      = module.vpc.vpc_id
  description = "HTTPS from the cluster to AWS service endpoints"

  ingress {
    description = "HTTPS from private subnets"
    from_port   = 443
    to_port     = 443
    protocol    = "tcp"
    cidr_blocks = module.vpc.private_subnets_cidr_blocks
  }
}

resource "aws_vpc_endpoint" "interface" {
  for_each            = toset(["bedrock-runtime", "secretsmanager"])
  vpc_id              = module.vpc.vpc_id
  service_name        = "com.amazonaws.${var.region}.${each.key}"
  vpc_endpoint_type   = "Interface"
  subnet_ids          = module.vpc.private_subnets
  security_group_ids  = [aws_security_group.endpoints.id]
  private_dns_enabled = true
}

# --- The provider key, and who may read it -----------------------------------

resource "aws_secretsmanager_secret" "bedrock_api_key" {
  name        = "${var.name}/bedrock-api-key"
  description = "Bedrock API key for the gateway; value set out of band and rotated"
  kms_key_id  = var.kms_key_arn
}

resource "aws_iam_role" "gateway" {
  name = "${var.name}-gateway"
  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect    = "Allow"
      Principal = { Service = "pods.eks.amazonaws.com" }
      Action    = ["sts:AssumeRole", "sts:TagSession"]
    }]
  })
}

resource "aws_iam_role_policy" "gateway_secret" {
  name = "read-bedrock-key"
  role = aws_iam_role.gateway.id
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect   = "Allow"
      Action   = ["secretsmanager:GetSecretValue", "secretsmanager:DescribeSecret"]
      Resource = aws_secretsmanager_secret.bedrock_api_key.arn
    }]
  })
}

# The Secrets Store CSI driver (AWS provider, usePodIdentity) mounts the key
# into the pod using this association; the gateway reads it as BEDROCK_API_KEY.
resource "aws_eks_pod_identity_association" "gateway" {
  cluster_name    = module.eks.cluster_name
  namespace       = var.namespace
  service_account = "agent-gateway"
  role_arn        = aws_iam_role.gateway.arn
}
