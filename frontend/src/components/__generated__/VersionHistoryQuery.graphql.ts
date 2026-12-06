/**
 * @generated SignedSource<<cf96dac9f927760aae5853944ef6eec2>>
 * @lightSyntaxTransform
 */

/* tslint:disable */
/* eslint-disable */
// @ts-nocheck

import { ConcreteRequest } from 'relay-runtime';
export type VersionHistoryQuery$variables = {
  id: string;
  type: string;
};
export type VersionHistoryQuery$data = {
  readonly contentVersions: ReadonlyArray<{
    readonly createdAt: any;
    readonly createdBy: string;
    readonly fields: any;
    readonly status: string;
    readonly version: number;
  }>;
};
export type VersionHistoryQuery = {
  response: VersionHistoryQuery$data;
  variables: VersionHistoryQuery$variables;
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
v2 = [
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
      }
    ],
    "concreteType": "ContentVersion",
    "kind": "LinkedField",
    "name": "contentVersions",
    "plural": true,
    "selections": [
      {
        "alias": null,
        "args": null,
        "kind": "ScalarField",
        "name": "version",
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
        "name": "createdBy",
        "storageKey": null
      },
      {
        "alias": null,
        "args": null,
        "kind": "ScalarField",
        "name": "createdAt",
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
      (v1/*:: as any*/)
    ],
    "kind": "Fragment",
    "metadata": null,
    "name": "VersionHistoryQuery",
    "selections": (v2/*:: as any*/),
    "type": "Query",
    "abstractKey": null
  },
  "kind": "Request",
  "operation": {
    "argumentDefinitions": [
      (v1/*:: as any*/),
      (v0/*:: as any*/)
    ],
    "kind": "Operation",
    "name": "VersionHistoryQuery",
    "selections": (v2/*:: as any*/)
  },
  "params": {
    "cacheID": "d823adf13bfb3ff0b6e0202a3c11cda5",
    "id": null,
    "metadata": {},
    "name": "VersionHistoryQuery",
    "operationKind": "query",
    "text": "query VersionHistoryQuery(\n  $type: String!\n  $id: ID!\n) {\n  contentVersions(type: $type, id: $id) {\n    version\n    status\n    createdBy\n    createdAt\n    fields\n  }\n}\n"
  }
};
})();

(node as any).hash = "353cd4b06af1d647b679d13af7834c84";

export default node;
