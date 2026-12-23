"""Deploy the monitoring chart with optional monitoring.values.local.yaml overrides."""
import argparse

import deploy


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Validate without deploying")
    deploy.deploy_releases([deploy.MONITORING], check=parser.parse_args().check)
