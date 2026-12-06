/**
 * @generated SignedSource<<f42669c585de794a4a11f5bf73804e04>>
 * @lightSyntaxTransform
 */

/* tslint:disable */
/* eslint-disable */
// @ts-nocheck

import { ConcreteRequest } from 'relay-runtime';
export type VersionHistoryRestoreMutation$variables = {
  id: string;
  type: string;
  version: number;
};
export type VersionHistoryRestoreMutation$data = {
  readonly restoreContentVersion: {
    readonly fields: any;
    readonly id: string;
    readonly status: string;
  };
};
export type VersionHistoryRestoreMutation = {
  response: VersionHistoryRestoreMutation$data;
  variables: VersionHistoryRestoreMutation$variables;
};

const node: ConcreteRequest = (function(){
var v0 = {
  "defaultValue": null,
  "kind": "LocalArgument",
  "name": "id"
},
v1 = {
  "defaultValue": null,
  "kind": "LocalArgument",
  "name": "type"
},
v2 = {
  "defaultValue": null,
  "kind": "LocalArgument",
  "name": "version"
},
v3 = [
  {
    "alias": null,
    "args": [
      {
        "kind": "Variable",
        "name": "id",
        "variableName": "id"
      },
      {
        "kind": "Variable",
        "name": "type",
        "variableName": "type"
      },
      {
        "kind": "Variable",
        "name": "version",
        "variableName": "version"
      }
    ],
    "concreteType": "ContentItem",
    "kind": "LinkedField",
    "name": "restoreContentVersion",
    "plural": false,
    "selections": [
      {
        "alias": null,
        "args": null,
        "kind": "ScalarField",
        "name": "id",
        "storageKey": null
      },
      {
        "alias": null,
        "args": null,
        "kind": "ScalarField",
        "name": "status",
        "storageKey": null
      },
      {
        "alias": null,
        "args": null,
        "kind": "ScalarField",
        "name": "fields",
        "storageKey": null
      }
    ],
    "storageKey": null
  }
];
return {
  "fragment": {
    "argumentDefinitions": [
      (v0/*:: as any*/),
      (v1/*:: as any*/),
      (v2/*:: as any*/)
    ],
    "kind": "Fragment",
    "metadata": null,
    "name": "VersionHistoryRestoreMutation",
    "selections": (v3/*:: as any*/),
    "type": "Mutation",
    "abstractKey": null
  },
  "kind": "Request",
  "operation": {
    "argumentDefinitions": [
      (v1/*:: as any*/),
      (v0/*:: as any*/),
      (v2/*:: as any*/)
    ],
    "kind": "Operation",
    "name": "VersionHistoryRestoreMutation",
    "selections": (v3/*:: as any*/)
  },
  "params": {
    "cacheID": "16f57c043155c865083e69566fb14f29",
    "id": null,
    "metadata": {},
    "name": "VersionHistoryRestoreMutation",
    "operationKind": "mutation",
    "text": "mutation VersionHistoryRestoreMutation(\n  $type: String!\n  $id: ID!\n  $version: Int!\n) {\n  restoreContentVersion(type: $type, id: $id, version: $version) {\n    id\n    status\n    fields\n  }\n}\n"
  }
};
})();

(node as any).hash = "4e5ffe4a82979421077837fd696e4403";

export default node;
