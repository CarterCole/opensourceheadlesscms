/**
 * @generated SignedSource<<34e0d8434b630bb131ff33365f84fa72>>
 * @lightSyntaxTransform
 */

/* tslint:disable */
/* eslint-disable */
// @ts-nocheck

import { ConcreteRequest } from 'relay-runtime';
export type ContentEditorPreviewMutation$variables = {
  id: string;
  type: string;
};
export type ContentEditorPreviewMutation$data = {
  readonly createPreviewLink: any;
};
export type ContentEditorPreviewMutation = {
  response: ContentEditorPreviewMutation$data;
  variables: ContentEditorPreviewMutation$variables;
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
    "kind": "ScalarField",
    "name": "createPreviewLink",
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
    "name": "ContentEditorPreviewMutation",
    "selections": (v2/*:: as any*/),
    "type": "Mutation",
    "abstractKey": null
  },
  "kind": "Request",
  "operation": {
    "argumentDefinitions": [
      (v1/*:: as any*/),
      (v0/*:: as any*/)
    ],
    "kind": "Operation",
    "name": "ContentEditorPreviewMutation",
    "selections": (v2/*:: as any*/)
  },
  "params": {
    "cacheID": "bba716ae196ddfc07d282da24b459a49",
    "id": null,
    "metadata": {},
    "name": "ContentEditorPreviewMutation",
    "operationKind": "mutation",
    "text": "mutation ContentEditorPreviewMutation(\n  $type: String!\n  $id: ID!\n) {\n  createPreviewLink(type: $type, id: $id)\n}\n"
  }
};
})();

(node as any).hash = "fc59adce873935618913fda5d57d9246";

export default node;
